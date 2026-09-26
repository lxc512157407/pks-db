//! MTR 语料回归复现（2026-09-26）：ALTER ADD COLUMN 后 `SELECT *` 在 NOT NULL
//! 列上炸 `declared as non-nullable but contains null values`。
//!
//! 语料锚点：corpus/mysql-mtr-slt/alter_table.slt cycle-1（v14 全量 4225 错中
//! 同形态 55 处：mysql 38 + tidb 17）。存储级 scan 已验证干净（见
//! pks-engine/tests/alter_addcolumn_regression.rs），本测试走 SQL router 全链路
//! （SQL 解析 → 路由 → DF 物化）复现真实故障面。

use pks_datafusion::auth::{scope_principal, Principal};
use pks_datafusion::PksSqlRouter;
use std::sync::Arc;

#[tokio::test]
async fn alter_addcolumn_select_star_survives_not_null_columns() {
    let db = Arc::new(pks_datafusion::engine::PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(Arc::clone(&db));

    scope_principal(Some(Principal::super_admin("repro")), async {
        router
            .execute("CREATE TABLE t1 (bandid INT NOT NULL PRIMARY KEY, payoutid INT NOT NULL)")
            .await
            .expect("建表应成功");
        router
            .execute(
                "INSERT INTO t1 (bandid, payoutid) VALUES (1,6),(2,6),(3,4),(4,9),(5,10),(6,1),(7,12),(8,12)",
            )
            .await
            .expect("8 行合法插入应成功");

        // 加列前先 SELECT 一次：区分"物化层本来就炸"vs"ADD COLUMN 之后才炸"
        let before = router.execute("SELECT * FROM t1").await;
        assert!(before.is_ok(), "加列前 SELECT * 不应失败: {:?}", before.err());

        router
            .execute("ALTER TABLE t1 ADD COLUMN new_col INT")
            .await
            .expect("ADD COLUMN 应成功");

        let after = router.execute("SELECT * FROM t1").await;
        assert!(
            after.is_ok(),
            "ADD COLUMN 后 SELECT * 不应失败: {:?}",
            after.err()
        );
    })
    .await;
}
