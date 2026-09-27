//! delete_rewrite_probe（自 context.rs 内联块外置，内容 1:1）。

#[cfg(all(test, feature = "sql-compat"))]
mod delete_rewrite_probe {
    use super::*;

    /// 第 58 轮：裸 DELETE FROM 经 ctx.sql 转写链 → TRUNCATE 全删
    /// （ncvoter 链路 DELETE 后 SELECT * 期望 0 行）。
    #[tokio::test]
    async fn probe_delete_truncate_rewrite() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open"));
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        let admin = Some(crate::auth::Principal::super_admin("probe"));
        let _ = crate::auth::scope_principal(admin.clone(), async {
            router
                .execute("CREATE TABLE delp (a INT)")
                .await
                .expect("create")
        })
        .await;
        let _ = crate::auth::scope_principal(admin.clone(), async {
            router
                .execute("INSERT INTO delp VALUES (1),(2)")
                .await
                .expect("insert")
        })
        .await;
        let _ = crate::auth::scope_principal(admin.clone(), async {
            router.execute("DELETE FROM delp").await.expect("delete")
        })
        .await;
        let out = crate::auth::scope_principal(admin, async {
            router
                .execute_rows("SELECT count(*) FROM delp")
                .await
                .expect("count")
        })
        .await;
        let cnt = out
            .first()
            .and_then(|r| r.as_object().and_then(|o| o.values().next().cloned()))
            .and_then(|v| v.as_i64());
        assert_eq!(cnt, Some(0), "router 层裸 DELETE 应全删");
    }

}
