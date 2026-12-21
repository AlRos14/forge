use sqlx::SqlitePool;

async fn fixture() -> SqlitePool {
    let pool = db::create_sqlite_pool("sqlite::memory:").await.unwrap();
    sqlx::raw_sql(include_str!("correction_pair.sql"))
        .execute(&pool)
        .await
        .unwrap();
    pool
}

async fn owned(pool: &SqlitePool, event: &str) -> bool {
    sqlx::query_scalar(include_str!("../correction_notification.sql"))
        .bind(event)
        .bind("t")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn waiting(pool: &SqlitePool, frontier: &str) -> bool {
    sqlx::query_scalar(include_str!("../../review_range/related_correction.sql"))
        .bind("child")
        .bind("t")
        .bind("r")
        .bind(frontier)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn p0_only_exact_automatic_correction_successes_skip_generic_turns() {
    let pool = fixture().await;
    for event in ["exec", "work", "land"] {
        assert!(owned(&pool, event).await);
    }
    for event in ["fail", "help", "unknown"] {
        assert!(!owned(&pool, event).await);
    }
    for (event, change) in [
        ("exec", "UPDATE execution SET work_unit_version=1"),
        ("work", "UPDATE domain_event SET actor_type='human'"),
        (
            "land",
            "UPDATE work_unit_auto_integration_receipt SET state='failed'",
        ),
        ("land", "UPDATE task_dispatch SET version=3"),
        (
            "work",
            "UPDATE task_review_policy_revision SET policy_json='{}'",
        ),
        (
            "work",
            "UPDATE review_finding_triage SET disposition='human'",
        ),
        (
            "work",
            "INSERT INTO review_correction_link VALUES ('t','r','first','a','unbound')",
        ),
        (
            "work",
            "UPDATE task_coordination SET authorization_version=8",
        ),
        ("work", "UPDATE task_coordination SET team_stale=1"),
        ("work", "UPDATE task_coordination SET revoked_at='now'"),
        ("work", "UPDATE work_unit SET provenance_id='other'"),
    ] {
        let pool = fixture().await;
        sqlx::query(change).execute(&pool).await.unwrap();
        assert!(!owned(&pool, event).await, "{change}");
    }
}

#[tokio::test]
async fn p0_related_automatic_correction_wait_is_bounded_and_scoped() {
    let pool = fixture().await;
    assert!(waiting(&pool, "base").await);
    assert!(!waiting(&pool, "earlier").await);
    for change in [
        "UPDATE review_finding_location SET path='elsewhere' WHERE finding_id='two'",
        "UPDATE review_correction_link SET repo_id='other' WHERE finding_id='two'",
        "UPDATE execution SET status='failed' WHERE id='y'",
        "UPDATE execution SET work_unit_version=2 WHERE id='y'",
        "UPDATE task_coordination SET team_stale=1",
        "UPDATE task_dispatch SET state='paused'",
        "UPDATE review_finding_triage SET authorization_version=6 WHERE finding_id='two'",
        "UPDATE work_unit_repository_integration SET finished_at=datetime('now','-21 minutes')",
        "DELETE FROM execution WHERE id='y'",
    ] {
        let pool = fixture().await;
        sqlx::query(change).execute(&pool).await.unwrap();
        assert!(!waiting(&pool, "base").await, "{change}");
    }
}
