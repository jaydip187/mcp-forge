use super::*;

fn tool(name: &str, desc: &str, path: &str, tags: &[&str]) -> ToolDef {
    serde_json::from_value(json!({
            "id": uuid::Uuid::new_v4(), "project_id": uuid::Uuid::new_v4(),
            "name": name, "description": desc, "enabled": true, "tags": tags,
            "kind": { "type": "http", "method": "GET", "base_url": "https://x.io", "path_template": path },
            "source": { "type": "manual" }, "overrides": {}, "response_shape": null,
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
}

#[test]
fn search_ranks_name_over_tags_over_description() {
    let tools = [
        tool(
            "list_orders",
            "Lists orders for a user",
            "/orders",
            &["orders"],
        ),
        tool("get_user", "Fetch one user", "/users/{id}", &["users"]),
        tool("ping", "Health check", "/ping", &[]),
    ];
    let names = |q: &str, n| {
        search_tools(&tools, q, n)
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names("user", 10), ["get_user", "list_orders"]);
    assert_eq!(names("orders", 10), ["list_orders"]);
    assert_eq!(names("health", 10), ["ping"]);
    assert!(names("nothing-matches", 10).is_empty());
    assert_eq!(names("", 2).len(), 2, "empty query lists tools");
    assert_eq!(names("user", 1), ["get_user"]);
}

fn person(kind: PersonKind) -> Person {
    Person {
        kind,
        subject: "idp|ann".into(),
        email: Some("ann@acme.test".into()),
        user_login: None,
        tenant_id: Uuid::nil(),
        tenant: "acme".into(),
        project: "shop".into(),
    }
}

#[test]
fn only_signed_in_people_have_an_identity() {
    let id = Uuid::new_v4();
    let ann = person(PersonKind::Identity(id));
    assert_eq!(ann.identity_id(), Some(id));
    assert_eq!(ann.login(), None);
    let mut ravi = person(PersonKind::Identity(id));
    ravi.user_login = Some("ravi".into());
    assert_eq!(ravi.login(), Some("ravi"));
    let user = Uuid::new_v4();
    let dana = Person::key_user(
        user,
        "dana".into(),
        Uuid::nil(),
        "acme".into(),
        "shop".into(),
    );
    assert_eq!(dana.identity_id(), None);
    assert_eq!(dana.login(), Some("dana"));
    assert_eq!(dana.subject, format!("user|{user}"));
    assert_eq!(dana.email, None);
}

#[test]
fn key_user_error_names_the_tool_and_reason() {
    assert_eq!(
        key_user_error("sync"),
        "tool `sync` needs a person who signs in; a user's access key can't use it"
    );
}

/// Keeps the claims it was asked to sign.
#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<forge_core::AssertionClaims>>);

impl forge_core::IdentitySigner for Recorder {
    fn assertion<'a>(
        &'a self,
        claims: &'a forge_core::AssertionClaims,
    ) -> forge_core::IdentityFuture<'a> {
        self.0.lock().unwrap().push(claims.clone());
        Box::pin(async { Ok("signed".to_owned()) })
    }
}

#[tokio::test]
async fn assertions_carry_login_for_key_users_only() {
    let rec = Arc::new(Recorder::default());
    let exec =
        Executors::new(Arc::new(forge_exec_http::DefaultSecretResolver)).with_identity(rec.clone());
    let user = Uuid::new_v4();
    let dana = Person::key_user(
        user,
        "dana".into(),
        Uuid::nil(),
        "acme".into(),
        "shop".into(),
    );
    let ann = person(PersonKind::Identity(Uuid::new_v4()));
    for p in [&dana, &ann] {
        mint(&exec, "https://api.example.com", 60, p, "list_orders")
            .await
            .unwrap();
    }
    let got = rec.0.lock().unwrap().clone();
    assert_eq!(got[0].subject, format!("user|{user}"));
    assert_eq!(got[0].login.as_deref(), Some("dana"));
    assert_eq!(got[0].email, None);
    assert_eq!(got[1].subject, "idp|ann");
    assert_eq!(got[1].login, None);
    assert_eq!(got[1].email.as_deref(), Some("ann@acme.test"));
}

#[test]
fn a_projects_own_name_wins_over_the_servers() {
    let mut s = ProjectSettings::default();
    let brand = ServerName("Harborline".into());
    let name = |s: &ProjectSettings, n| info_for(s, n).server_info.name;
    assert_eq!(name(&s, None), "mcp-forge");
    assert_eq!(name(&s, Some(&brand)), "Harborline");
    s.server_name = Some("Orders API".into());
    assert_eq!(name(&s, Some(&brand)), "Orders API");
}
