//! Tenants whose people sign in with a password.

use forge_core::TenantId;
use forge_store::{LinkKind, NewTenantUser};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

use super::browser::{Browser, Page};
use super::{Hosted, BASE};

pub const PW: &str = "correct horse battery staple";
pub const LOGIN: &str = "https://mcp.test/login";

pub fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
}

/// Where a tenant's pages are.
pub fn site(t: &str) -> String {
    format!("https://{BASE}/t/{t}")
}

/// A form post that arrives from its own address, so tests don't share the
/// limit on attempts per address.
pub async fn post(b: &Browser, url: &str, form: &[(&str, &str)]) -> Page {
    let id = Uuid::new_v4().as_u128();
    let ip = format!("10.{}.{}.{}", id as u8, (id >> 8) as u8, (id >> 16) as u8);
    b.send_with(Method::POST, url, Some(form), &[("x-forwarded-for", &ip)])
        .await
}

/// A sign-in at `/login`.
pub async fn sign_in(b: &Browser, login: &str, pw: &str) -> Page {
    post(b, LOGIN, &[("login", login), ("password", pw)]).await
}

pub struct Person {
    pub tenant: TenantId,
    pub member: Uuid,
    pub user: Uuid,
}

impl Hosted {
    pub async fn tenant_id(&self, t: &str) -> TenantId {
        let op = self.state.store.operator();
        op.tenant_by_slug(t).await.unwrap().id
    }

    /// A new tenant with admin `ann-{slug}`, whose password is [`PW`]: slug
    /// and member id.
    pub async fn admin(&self) -> (String, Uuid) {
        let t = uniq("t");
        let v = self
            .ok(
                Method::POST,
                "/tenants",
                json!({ "slug": t, "name": format!("Name {t}"), "admin_login": "ann", "admin_email": "ann@acme.example" }),
            )
            .await;
        let url = v["invite"]["url"].as_str().unwrap();
        let ts = self.tenant_store(&t).await;
        let hash = mcp_forge::login::hash_password(PW);
        let account = ts
            .consume_link(url.split("token=").nth(1).unwrap(), &hash)
            .await
            .unwrap();
        (t, account.member_id)
    }

    /// A user of tenant `t` under exactly `login` (as older ones may be),
    /// with a sign-in whose password is `pw`, if any.
    pub async fn person(&self, t: &str, login: &str, pw: Option<&str>) -> Person {
        let tenant = self.tenant_id(t).await;
        let ts = self.state.store.tenant(tenant);
        let user = NewTenantUser {
            contact_email: None,
            login: login.into(),
            display_name: String::new(),
            projects: None,
        };
        let user = ts.add_user(&user, "test").await.unwrap().id;
        let member = Uuid::new_v4();
        let identity = self
            .state
            .store
            .operator()
            .upsert_identity("local", &format!("{}:{member}", tenant.0), None, None)
            .await
            .unwrap()
            .id;
        ts.attach_sign_in(user, member, identity, "test")
            .await
            .unwrap();
        if let Some(pw) = pw {
            let (link, _) = ts
                .issue_link(member, LinkKind::Invite, "test")
                .await
                .unwrap();
            ts.consume_link(&link, &mcp_forge::login::hash_password(pw))
                .await
                .unwrap();
        }
        Person {
            tenant,
            member,
            user,
        }
    }

    /// How many failed sign-ins are counted for a member, and whether they
    /// are locked out.
    pub async fn failures(&self, member: Uuid) -> (i32, bool) {
        sqlx::query_as(
            "SELECT failed_count, coalesce(locked_until > now(), false) \
             FROM local_accounts WHERE member_id = $1",
        )
        .bind(member.to_string())
        .fetch_one(forge_store::pg_test::operator_pool(&self.state.store))
        .await
        .unwrap()
    }

    /// A verified custom domain for tenant `t`.
    pub async fn domain(&self, t: &str) -> String {
        let d = format!("{}.test", uniq("d"));
        sqlx::query(
            "INSERT INTO tenant_domains (tenant_id, domain, verify_token, created_at, verified_at) \
             VALUES ($1, $2, $3, now(), now())",
        )
        .bind(self.tenant_id(t).await.0.to_string())
        .bind(&d)
        .bind(uniq("v"))
        .execute(forge_store::pg_test::operator_pool(&self.state.store))
        .await
        .unwrap();
        d
    }
}

/// Who `b` is signed in as on `origin`: status and `/auth/me`.
pub async fn me(b: &Browser, origin: &str) -> (u16, Value) {
    b.api(Method::GET, &format!("{origin}/auth/me"), None, None)
        .await
}
