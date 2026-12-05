//! Phase 6b: staged template rollouts. A new version reaches the canary
//! tenants (and a fixed share of the rest) first; everyone else waits for
//! the operator to promote it.
#![cfg(feature = "hosted")]

mod hosted_common;

use std::time::Duration;

use forge_core::Stage;
use forge_hosted::rollout::in_stage;
use hosted_common::{Hosted, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

fn doc(description: &str) -> String {
    format!(
        "version: 2\nvariables:\n  api: {{ type: url, description: \"API root\" }}\ntools:\n\
         - name: list_items\n  key: list\n  description: {description}\n  \
         kind: {{ type: http, method: GET, base_url: \"{{{{var.api}}}}\", path_template: /items }}\n"
    )
}

async fn publish(h: &Hosted, tpl: &str, n: i32, description: &str) {
    h.ok(
        Method::POST,
        &format!("/templates/{tpl}/versions"),
        json!({ "document": doc(description) }),
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/templates/{tpl}/versions/{n}/publish"),
        Value::Null,
    )
    .await;
}

/// The version `tenant`'s `crm` instance is on.
async fn version(h: &Hosted, tenant: &str) -> i64 {
    let list = h
        .ok(
            Method::GET,
            &format!("/tenants/{tenant}/projects"),
            Value::Null,
        )
        .await;
    list.as_array()
        .unwrap()
        .iter()
        .find(|p| p["slug"] == "crm")
        .unwrap()["template"]["version"]
        .as_i64()
        .unwrap()
}

/// Waits until the template's rollout has settled.
async fn settled(h: &Hosted, tpl: &str) -> Value {
    for _ in 0..100 {
        let s = h
            .ok(
                Method::GET,
                &format!("/templates/{tpl}/rollout"),
                Value::Null,
            )
            .await;
        if s["running"] == false {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the rollout didn't finish");
}

#[tokio::test]
async fn staged_rollout_updates_canaries_then_everyone() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let tenants: Vec<String> = (0..3).map(|_| uniq("t")).collect();
    let tpl = uniq("tpl");
    // Percent 0: only the listed canary goes first.
    h.ok(
        Method::POST,
        "/templates",
        json!({ "slug": tpl, "name": "CRM", "rollout": "staged",
                "stage": { "canaries": [tenants[0]], "percent": 0 } }),
    )
    .await;
    publish(&h, &tpl, 1, "List items").await;
    for t in &tenants {
        h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
            .await;
        h.ok(
            Method::POST,
            &format!("/tenants/{t}/projects?dry_run=false"),
            json!({ "slug": "crm", "name": "CRM", "template": tpl,
                    "variables": { "api": "https://api.example.com" } }),
        )
        .await;
    }

    publish(&h, &tpl, 2, "List the items").await;
    let status = settled(&h, &tpl).await;
    assert_eq!(version(&h, &tenants[0]).await, 2, "the canary is updated");
    assert_eq!(version(&h, &tenants[1]).await, 1);
    assert_eq!(version(&h, &tenants[2]).await, 1);
    assert_eq!(status["stage"]["phase"], "canary", "{status}");
    assert_eq!(status["stage"]["canaries"], json!([tenants[0]]));
    assert_eq!(status["stage"]["percent"], 0);

    let promoted = h
        .ok(
            Method::POST,
            &format!("/templates/{tpl}/rollout/promote"),
            Value::Null,
        )
        .await;
    assert_eq!(promoted["promoted_version"], 2);
    let status = settled(&h, &tpl).await;
    for t in &tenants {
        assert_eq!(version(&h, t).await, 2, "{t}");
    }
    assert_eq!(status["stage"]["phase"], "everyone");

    // Promotion is per version: the next one starts with the canary again.
    publish(&h, &tpl, 3, "List all items").await;
    settled(&h, &tpl).await;
    assert_eq!(version(&h, &tenants[0]).await, 3);
    assert_eq!(version(&h, &tenants[1]).await, 2);

    // Promote needs a staged template and the write scope.
    let manual = uniq("tpl");
    h.ok(
        Method::POST,
        "/templates",
        json!({ "slug": manual, "name": "M" }),
    )
    .await;
    // Published, so only the mode can be the reason.
    publish(&h, &manual, 1, "List items").await;
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/templates/{manual}/rollout/promote"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 409);
}

#[tokio::test]
async fn stage_settings_are_checked() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    for bad in [
        json!({ "rollout": "staged" }),
        json!({ "rollout": "staged", "stage": { "canaries": [], "percent": 101 } }),
        json!({ "rollout": "staged", "stage": { "canaries": ["Not A Slug!"], "percent": 5 } }),
        json!({ "rollout": "auto", "stage": { "canaries": [], "percent": 5 } }),
    ] {
        let mut body = json!({ "slug": uniq("tpl"), "name": "X" });
        body.as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        let (s, v) = h.api(Method::POST, "/templates", BOOT, body).await;
        assert_eq!(s, 422, "{bad} → {v}");
    }
}

#[test]
fn percent_selection_is_deterministic() {
    let tpl = Uuid::new_v4();
    let stage = |percent: u8| Stage {
        canaries: vec!["vip".into()],
        percent,
    };
    let tenants: Vec<Uuid> = (0..2000).map(|_| Uuid::new_v4()).collect();
    let picked = |p: u8| {
        tenants
            .iter()
            .filter(|t| in_stage(tpl, **t, "someone", &stage(p)))
            .count()
    };
    assert_eq!(picked(0), 0);
    assert_eq!(picked(100), tenants.len());
    let thirty = picked(30);
    assert!((450..=750).contains(&thirty), "{thirty}");
    // The same answer every time, and a bigger share keeps the smaller one.
    assert_eq!(picked(30), thirty);
    for t in &tenants {
        if in_stage(tpl, *t, "x", &stage(10)) {
            assert!(in_stage(tpl, *t, "x", &stage(50)));
        }
    }
    // Canaries always go first; another template picks other tenants.
    assert!(in_stage(tpl, tenants[0], "vip", &stage(0)));
    let other = Uuid::new_v4();
    let differ = tenants
        .iter()
        .filter(|t| in_stage(tpl, **t, "x", &stage(50)) != in_stage(other, **t, "x", &stage(50)))
        .count();
    assert!(differ > 500, "{differ}");
}
