//! plan66 S5 场景 2/6：AS OF 时间旅行（基线 + 多次写 → 各代快照读取一致性）。
//!
//! 期望值 = **写入序列的手工推导**（第 N 代快照 = 该时点最后一次提交的状态；
//! 旧代快照不随后续写入漂移），不跑引擎取输出。
//!
//! 轴口径：`SNAPSHOT TABLE` 打代 + `TIMESTAMP AS OF <commit watermark>` 读代
//! （plan64 文件快照代际轴）。LSN 轴（`FOR SYSTEM_TIME AS OF <lsn>`）由
//! tests/pitr_sql_tests.rs 专测，本场景不重复；两轴并存是产品语义。
//!
//! 人核验锚点：
//! 1. wm1 代 = {1 alice, 2 bob}；后续 UPDATE+INSERT 后同 wm1 两次读取一致（旧值不可变）。
//! 2. wm2 代 = {1 alice2, 2 bob, 3 carol}；当前态 == wm2。
//! 3. 早于首代的水位必须显式报错（fail-closed，不静默返回当前态）。

#![cfg(feature = "datafusion-integration")]

use std::sync::Arc;

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::sql_http_handler::handle_sql_post;
use pks_db::sql_compat::{SqlRequest, SqlResponse};

async fn exec_scoped(db: &Arc<PksDb>, sql: &str) -> SqlResponse {
    let db = Arc::clone(db);
    let sql = sql.to_string();
    scope_with_auth(Some(Principal::super_admin("scenario-s5b")), None, async move {
        handle_sql_post(SqlRequest { sql, transaction_id: None }, &db).await
    })
    .await
}

/// 从 `SNAPSHOT TABLE` 响应提取水位（"...commit watermark = <n>..."）。
fn watermark_of(resp: &SqlResponse) -> u64 {
    let msg = resp.message.as_deref().unwrap_or_default();
    let marker = "commit watermark = ";
    let start = msg
        .find(marker)
        .unwrap_or_else(|| panic!("SNAPSHOT TABLE 响应缺水位: {msg}"))
        + marker.len();
    let digits: String = msg[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().expect("水位是数字")
}

/// 行集规范化：按 id 升序 → (id, name) 列表（JSON 对象跨入口键序不保证）。
fn id_names(rows: &[serde_json::Value]) -> Vec<(i64, String)> {
    let mut out: Vec<(i64, String)> = rows
        .iter()
        .map(|r| {
            (
                r.get("id").and_then(|v| v.as_i64()).expect("id 列"),
                r.get("name")
                    .and_then(|v| v.as_str())
                    .expect("name 列")
                    .to_string(),
            )
        })
        .collect();
    out.sort_unstable();
    out
}

#[tokio::test]
async fn snapshot_generations_hold_old_values_immutable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(
        PksDbBuilder::persistent(dir.path().join("asof"))
            .build()
            .expect("persistent build"),
    );

    let resp = exec_scoped(&db, "CREATE TABLE tt_users (id BIGINT PRIMARY KEY, name VARCHAR)").await;
    assert!(resp.success, "建表失败: {:?}", resp.message);
    let resp = exec_scoped(
        &db,
        "INSERT INTO tt_users VALUES (1, 'alice'), (2, 'bob')",
    )
    .await;
    assert!(resp.success, "基线写入失败: {:?}", resp.message);

    // 代 1：{1 alice, 2 bob}
    let resp = exec_scoped(&db, "SNAPSHOT TABLE tt_users").await;
    assert!(resp.success, "第一代快照失败: {:?}", resp.message);
    let wm1 = watermark_of(&resp);

    // 代 1 之后两次写：UPDATE 1、INSERT 3
    for sql in [
        "UPDATE tt_users SET name = 'alice2' WHERE id = 1",
        "INSERT INTO tt_users VALUES (3, 'carol')",
    ] {
        let resp = exec_scoped(&db, sql).await;
        assert!(resp.success, "{sql} 失败: {:?}", resp.message);
    }

    // 代 1 旧值不可变（第二次读取，写入已发生）——手工推导：alice/bob 原样
    let resp = exec_scoped(
        &db,
        &format!("SELECT id, name FROM tt_users TIMESTAMP AS OF {wm1} ORDER BY id"),
    )
    .await;
    assert!(resp.success, "AS OF 代1 读取失败: {:?}", resp.message);
    assert_eq!(
        id_names(&resp.rows),
        vec![(1, "alice".into()), (2, "bob".into())],
        "代 1 快照必须保持写入前旧值（alice 不是 alice2，也不含 carol）"
    );

    // 代 2：{1 alice2, 2 bob, 3 carol}
    let resp = exec_scoped(&db, "SNAPSHOT TABLE tt_users").await;
    assert!(resp.success, "第二代快照失败: {:?}", resp.message);
    let wm2 = watermark_of(&resp);
    assert!(wm2 > wm1, "第二代水位必须严格大于第一代（wm1={wm1}, wm2={wm2}）");

    let resp = exec_scoped(
        &db,
        &format!("SELECT id, name FROM tt_users TIMESTAMP AS OF {wm2} ORDER BY id"),
    )
    .await;
    assert!(resp.success, "AS OF 代2 读取失败: {:?}", resp.message);
    assert_eq!(
        id_names(&resp.rows),
        vec![
            (1, "alice2".into()),
            (2, "bob".into()),
            (3, "carol".into())
        ],
        "代 2 快照 = 该时点提交状态"
    );

    // 当前态 == 代 2（无后续写）
    let resp = exec_scoped(&db, "SELECT id, name FROM tt_users ORDER BY id").await;
    assert!(resp.success, "当前态读取失败: {:?}", resp.message);
    assert_eq!(
        id_names(&resp.rows),
        vec![
            (1, "alice2".into()),
            (2, "bob".into()),
            (3, "carol".into())
        ],
        "当前态必须与最近一代快照一致"
    );

    // 早于首代：显式报错（不静默返回当前态）
    let resp = exec_scoped(
        &db,
        &format!(
            "SELECT id, name FROM tt_users TIMESTAMP AS OF {}",
            wm1.saturating_sub(1)
        ),
    )
    .await;
    assert!(
        !resp.success,
        "早于首代的水位必须 fail-closed，实际返回 rows={:?}",
        resp.rows
    );
}
