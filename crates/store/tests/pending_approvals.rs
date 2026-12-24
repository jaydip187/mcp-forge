//! Tool calls waiting for a person's approval, kept in Postgres so any
//! server can take the answer.
#![cfg(feature = "pg")]

use std::time::Duration;

use forge_core::{ApprovalDecision, ProjectInput, TenantId};
use forge_store::{pg_test, NewPendingApproval, Store, StoreError, MAX_PENDING_APPROVALS};
use serde_json::json;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

async fn project(store: &Store, t: TenantId) -> Uuid {
    store
        .tenant(t)
        .create_project(&ProjectInput {
            name: "Orders".into(),
            slug: Some("orders".into()),
        })
        .await
        .unwrap()
        .id
}

fn call(project_id: Uuid, identity: Option<Uuid>) -> NewPendingApproval {
    NewPendingApproval {
        id: Uuid::new_v4(),
        project_id,
        tool_id: Uuid::new_v4(),
        tool_name: "refund".into(),
        client: Some("cursor 1.0".into()),
        asked_by: "ravi".into(),
        identity,
        arguments: json!({ "order": 7 }),
        asked_client: false,
        timeout: Duration::from_secs(300),
    }
}

async fn sql(store: &Store, q: &str, id: Uuid) {
    let n = sqlx::query(q)
        .bind(id.to_string())
        .execute(pg_test::operator_pool(store))
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(n, 1, "{q}");
}

#[tokio::test]
async fn first_answer_wins() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let c = call(p, None);
    ts.open_approval(&c).await.unwrap();

    let listed = ts.list_approvals(None).await.unwrap();
    assert_eq!(listed.len(), 1);
    let l = &listed[0];
    assert_eq!((l.id, l.project_id, l.tool_id), (c.id, p, c.tool_id));
    assert_eq!((&*l.project_slug, &*l.project_name), ("orders", "Orders"));
    assert_eq!((&*l.tool_name, &*l.asked_by), ("refund", "ravi"));
    assert_eq!(l.arguments, json!({ "order": 7 }));
    assert_eq!((l.expires_at - l.created_at).num_seconds(), 300);
    assert_eq!(ts.poll_approval(c.id, true).await.unwrap(), None);

    // Two people at once: exactly one answer counts.
    let (a, b) = tokio::join!(
        ts.decide_approval(c.id, ApprovalDecision::Approved, "ann"),
        ts.decide_approval(c.id, ApprovalDecision::Denied, "bob"),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(a != b, "{a} {b}");
    let won = if a {
        (ApprovalDecision::Approved, Some("ann".to_owned()))
    } else {
        (ApprovalDecision::Denied, Some("bob".to_owned()))
    };
    assert_eq!(
        ts.poll_approval(c.id, false).await.unwrap(),
        Some(won.clone())
    );
    // The holder's timeout comes too late: the person's answer stands.
    assert_eq!(
        ts.end_approval(c.id, ApprovalDecision::TimedOut, None)
            .await
            .unwrap(),
        won
    );
    assert!(ts.list_approvals(None).await.unwrap().is_empty());
    assert!(matches!(
        ts.get_approval(c.id).await,
        Err(StoreError::NotFound(_))
    ));

    // And the other way round.
    let c = call(p, None);
    ts.open_approval(&c).await.unwrap();
    let ended = ts
        .end_approval(c.id, ApprovalDecision::TimedOut, None)
        .await
        .unwrap();
    assert_eq!(ended, (ApprovalDecision::TimedOut, None));
    assert!(!ts
        .decide_approval(c.id, ApprovalDecision::Approved, "ann")
        .await
        .unwrap());
}

#[tokio::test]
async fn expired_or_silent_calls_cannot_be_answered() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    for (what, change) in [
        (
            "expired",
            "UPDATE pending_approvals SET expires_at = now() WHERE id = $1",
        ),
        (
            "silent",
            "UPDATE pending_approvals SET renewed_at = now() - interval '16 seconds' WHERE id = $1",
        ),
    ] {
        let c = call(p, None);
        ts.open_approval(&c).await.unwrap();
        sql(&s, change, c.id).await;
        assert!(ts.list_approvals(None).await.unwrap().is_empty(), "{what}");
        assert!(ts.get_approval(c.id).await.is_err(), "{what}");
        assert!(
            !ts.decide_approval(c.id, ApprovalDecision::Approved, "ann")
                .await
                .unwrap(),
            "{what}"
        );
        if what == "silent" {
            // Looking without renewing changes nothing; renewing brings it back.
            assert_eq!(ts.poll_approval(c.id, false).await.unwrap(), None);
            assert!(ts.get_approval(c.id).await.is_err());
            assert_eq!(ts.poll_approval(c.id, true).await.unwrap(), None);
            assert!(ts.get_approval(c.id).await.is_ok());
        }
    }
}

#[tokio::test]
async fn another_tenant_sees_nothing() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let p = project(&s, t).await;
    let me = Uuid::new_v4();
    let (mine, keys) = (call(p, Some(me)), call(p, None));
    let ts = s.tenant(t);
    ts.open_approval(&mine).await.unwrap();
    ts.open_approval(&keys).await.unwrap();

    let own = ts.list_approvals(Some(me)).await.unwrap();
    assert_eq!(own.iter().map(|c| c.id).collect::<Vec<_>>(), [mine.id]);
    assert!(ts
        .list_approvals(Some(Uuid::new_v4()))
        .await
        .unwrap()
        .is_empty());
    let all = ts.list_approvals(None).await.unwrap();
    assert_eq!(
        all.iter().map(|c| c.id).collect::<Vec<_>>(),
        [mine.id, keys.id],
        "oldest first"
    );

    let other = s.tenant(pg_test::new_tenant(&s).await);
    assert!(other.list_approvals(None).await.unwrap().is_empty());
    assert!(other.get_approval(mine.id).await.is_err());
    assert!(!other
        .decide_approval(mine.id, ApprovalDecision::Approved, "eve")
        .await
        .unwrap());
    assert!(other.poll_approval(mine.id, true).await.is_err());
    assert!(other.open_approval(&call(p, None)).await.is_err());
    assert_eq!(ts.poll_approval(mine.id, false).await.unwrap(), None);
}

#[tokio::test]
async fn call_101_is_refused() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    assert_eq!(MAX_PENDING_APPROVALS, 100);
    let first = call(p, None);
    ts.open_approval(&first).await.unwrap();
    for _ in 1..98 {
        ts.open_approval(&call(p, None)).await.unwrap();
    }
    // Two places left and four at once: the limit holds.
    let (a, b, c, d) = (call(p, None), call(p, None), call(p, None), call(p, None));
    let r = tokio::join!(
        ts.open_approval(&a),
        ts.open_approval(&b),
        ts.open_approval(&c),
        ts.open_approval(&d)
    );
    let r = [r.0, r.1, r.2, r.3];
    assert_eq!(r.iter().filter(|x| x.is_ok()).count(), 2);
    assert!(r
        .iter()
        .filter_map(|x| x.as_ref().err())
        .all(|e| matches!(e, StoreError::Conflict(_))));
    // An answered call makes room.
    assert!(ts
        .decide_approval(first.id, ApprovalDecision::Denied, "ann")
        .await
        .unwrap());
    ts.open_approval(&call(p, None)).await.unwrap();
}

#[tokio::test]
async fn ended_calls_are_deleted_after_a_day() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let (waiting, recent, old, lost) = (call(p, None), call(p, None), call(p, None), call(p, None));
    for c in [&waiting, &recent, &old, &lost] {
        ts.open_approval(c).await.unwrap();
    }
    for c in [&recent, &old] {
        ts.end_approval(c.id, ApprovalDecision::TimedOut, None)
            .await
            .unwrap();
    }
    sql(
        &s,
        "UPDATE pending_approvals SET ended_at = now() - interval '25 hours' WHERE id = $1",
        old.id,
    )
    .await;
    // Its server died: never ended, long expired.
    sql(
        &s,
        "UPDATE pending_approvals SET expires_at = now() - interval '25 hours' WHERE id = $1",
        lost.id,
    )
    .await;
    let before = chrono::Utc::now() - chrono::Duration::hours(24);
    // Not the count: the test below cleans up the same table and may get there first.
    s.operator().delete_ended_approvals(before).await.unwrap();
    assert!(ts.poll_approval(waiting.id, false).await.is_ok());
    assert!(ts.poll_approval(recent.id, false).await.is_ok());
    assert!(ts.poll_approval(old.id, false).await.is_err());
    assert!(ts.poll_approval(lost.id, false).await.is_err());
}

#[tokio::test]
async fn ended_calls_keep_no_arguments() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let (answered, ended, left) = (call(p, None), call(p, None), call(p, None));
    for c in [&answered, &ended, &left] {
        ts.open_approval(c).await.unwrap();
    }
    assert!(ts
        .decide_approval(answered.id, ApprovalDecision::Approved, "ann")
        .await
        .unwrap());
    ts.end_approval(ended.id, ApprovalDecision::TimedOut, None)
        .await
        .unwrap();
    // Its server crashed: nobody ended it, and the clean-up finds it.
    sql(
        &s,
        "UPDATE pending_approvals SET expires_at = now() - interval '1 minute' WHERE id = $1",
        left.id,
    )
    .await;
    s.operator()
        .delete_ended_approvals(chrono::Utc::now() - chrono::Duration::hours(24))
        .await
        .unwrap();
    for c in [answered, ended, left] {
        let kept: String =
            sqlx::query_scalar("SELECT arguments FROM pending_approvals WHERE id = $1")
                .bind(c.id.to_string())
                .fetch_one(pg_test::operator_pool(&s))
                .await
                .unwrap();
        assert_eq!(kept, "{}");
    }
}
