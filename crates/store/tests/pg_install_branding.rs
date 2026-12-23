//! The operator's own branding on Postgres: storage, who may read it, and
//! what its migration does to an existing install.
#![cfg(feature = "pg")]

use forge_core::{BrandImage, BrandTheme, ImageInfo, InstallBranding, TenantId};
use forge_store::{pg_test, Store};
use sqlx::{Connection, PgConnection, Row};
use tokio::sync::Mutex;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");
/// One row and three images per install: tests take turns.
static ONE: Mutex<()> = Mutex::const_new(());
const OLD_SCOPES: [&str; 16] = [
    "tenants:read",
    "tenants:write",
    "secrets:write",
    "keys:write",
    "calls:read",
    "tokens:write",
    "templates:read",
    "templates:write",
    "members:write",
    "grants:write",
    "audit:read",
    "usage:read",
    "webhooks:write",
    "signing-keys:write",
    "credentials:write",
    "projects:write",
];

fn info(side: u32) -> ImageInfo {
    ImageInfo {
        content_type: "image/png",
        width: side,
        height: side,
    }
}

fn named(name: &str) -> InstallBranding {
    InstallBranding {
        product_name: Some(name.into()),
        primary_color: Some("#17635a".into()),
        theme: BrandTheme::Dark,
    }
}

#[tokio::test]
async fn settings_and_images_round_trip() {
    let _one = ONE.lock().await;
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let op = s.operator();
    op.reset_install_branding().await.unwrap();
    assert_eq!(
        op.install_branding().await.unwrap(),
        (InstallBranding::default(), vec![])
    );
    op.put_install_branding(&named("Harborline")).await.unwrap();
    let v1 = op
        .put_brand_image(BrandImage::Logo, &info(64), b"one")
        .await
        .unwrap();
    // The first 16 hex characters of the SHA-256.
    assert_eq!(v1, "7692c3ad3540bb80");
    let v2 = op
        .put_brand_image(BrandImage::Logo, &info(128), b"two!")
        .await
        .unwrap();
    assert_ne!(v1, v2);
    let (b, images) = op.install_branding().await.unwrap();
    assert_eq!(b, named("Harborline"));
    assert_eq!(images.len(), 1);
    let i = &images[0];
    assert_eq!((i.kind, i.width, i.height), (BrandImage::Logo, 128, 128));
    assert_eq!((i.size, i.version.as_str()), (4, v2.as_str()));
    let (found, bytes) = op.brand_image(BrandImage::Logo).await.unwrap().unwrap();
    assert_eq!((&found, bytes.as_slice()), (i, b"two!".as_slice()));
    assert!(op.brand_image(BrandImage::Icon).await.unwrap().is_none());
    op.delete_brand_image(BrandImage::Logo).await.unwrap();
    op.delete_brand_image(BrandImage::Logo).await.unwrap();
    assert!(op.brand_image(BrandImage::Logo).await.unwrap().is_none());
}

#[tokio::test]
async fn reset_clears_everything() {
    let _one = ONE.lock().await;
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let op = s.operator();
    op.put_install_branding(&named("Harborline")).await.unwrap();
    for kind in BrandImage::ALL {
        op.put_brand_image(kind, &info(300), b"x").await.unwrap();
    }
    assert_eq!(op.install_branding().await.unwrap().1.len(), 3);
    op.reset_install_branding().await.unwrap();
    assert_eq!(
        op.install_branding().await.unwrap(),
        (InstallBranding::default(), vec![])
    );
}

#[tokio::test]
async fn app_role_cant_read_brand_tables() {
    if pg_test::store(NAME).await.is_none() {
        return;
    }
    let mut app = PgConnection::connect(&pg_test::url_for(NAME, "forge_app").unwrap())
        .await
        .unwrap();
    for table in ["install_branding", "install_brand_images"] {
        let e = sqlx::query(&format!("SELECT * FROM {table}"))
            .fetch_all(&mut app)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("permission denied"), "{e}");
    }
}

/// An install as 0025 left it, with accounts, a token, a domain and the home
/// tenant's user; then 0026, run by a schema owner with no special rights.
#[tokio::test]
async fn migration_updates_an_existing_install() {
    let Some((old, owner)) = pg_test::store_until(NAME, 25).await else {
        return;
    };
    let mut c = PgConnection::connect(&owner).await.unwrap();
    let account = |name: &'static str, scopes: &[&str]| {
        let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
        sqlx::query(
            "INSERT INTO operator_accounts (id, username, password_hash, scopes) \
             VALUES ($1, $2, 'x', $3)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(name)
        .bind(scopes)
    };
    account("full", &OLD_SCOPES).execute(&mut c).await.unwrap();
    account("most", &OLD_SCOPES[..15])
        .execute(&mut c)
        .await
        .unwrap();
    let (token, _) = old
        .operator()
        .create_operator_token("robot", &OLD_SCOPES, None)
        .await
        .unwrap();
    let t = TenantId(Uuid::new_v4());
    sqlx::query(
        "INSERT INTO tenants (id, slug, name, status, policy, data_key, data_key_kek, created_at, updated_at) \
         VALUES ($1, 'old', 'Old', 'active', '{}', $2, 'test', now(), now())",
    )
    .bind(t.0.to_string())
    .bind(vec![0u8; 32])
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tenant_domains (tenant_id, domain, verify_token, created_at) \
         VALUES ($1, 'mcp.old.test', 'tok', now())",
    )
    .bind(t.0.to_string())
    .execute(&mut c)
    .await
    .unwrap();
    for (login, by) in [("operator", "mcp-forge"), ("ann", "operator:full")] {
        sqlx::query(
            "INSERT INTO tenant_users (id, tenant_id, login, display_name, created_by, created_at) \
             VALUES ($1, $2, $3, $3, $4, now())",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(t.0.to_string())
        .bind(login)
        .bind(by)
        .execute(&mut c)
        .await
        .unwrap();
    }

    // Row-level security is forced, so it binds a plain owner too.
    sqlx::raw_sql(
        "GRANT ALL ON SCHEMA public TO forge_app; \
         ALTER TABLE operator_accounts OWNER TO forge_app; \
         ALTER TABLE tenant_domains OWNER TO forge_app; \
         ALTER TABLE tenant_users OWNER TO forge_app; \
         SET ROLE forge_app;",
    )
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../migrations-pg/0026_install_branding.sql"
    ))
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql("RESET ROLE").execute(&mut c).await.unwrap();

    let has = |row: &sqlx::postgres::PgRow| {
        row.get::<Vec<String>, _>(0)
            .contains(&"branding:write".to_owned())
    };
    for (name, want) in [("full", true), ("most", false)] {
        let row = sqlx::query("SELECT scopes FROM operator_accounts WHERE username = $1")
            .bind(name)
            .fetch_one(&mut c)
            .await
            .unwrap();
        assert_eq!(has(&row), want, "{name}");
    }
    assert!(!token.scopes.contains(&"branding:write".to_owned()));
    let tokens: String =
        sqlx::query_scalar("SELECT string_agg(t::text, ' ') FROM operator_tokens t")
            .fetch_one(&mut c)
            .await
            .unwrap();
    assert!(!tokens.contains("branding:write"), "{tokens}");
    let neutral: bool = sqlx::query_scalar("SELECT neutral_record FROM tenant_domains")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert!(!neutral, "domains added before keep the old record");
    let by: Vec<(String, String)> =
        sqlx::query_as("SELECT login, created_by FROM tenant_users ORDER BY login")
            .fetch_all(&mut c)
            .await
            .unwrap();
    assert_eq!(
        by,
        [
            ("ann".to_owned(), "operator:full".to_owned()),
            ("operator".to_owned(), "setup".to_owned())
        ]
    );
    let forced: bool = sqlx::query_scalar(
        "SELECT relrowsecurity AND relforcerowsecurity FROM pg_class WHERE relname = 'tenant_users'",
    )
    .fetch_one(&mut c)
    .await
    .unwrap();
    assert!(forced);
}

/// The same through the real migrator.
#[tokio::test]
async fn migrator_applies_it() {
    let Some((_, owner)) = pg_test::store_until(NAME, 24).await else {
        return;
    };
    Store::migrate_pg(&owner).await.unwrap();
}
