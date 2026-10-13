//! plan64：SNAPSHOT TABLE 在 plugin（pgwire/MCP，SqlCompatPlugin）路径的 e2e。
//!
//! 背景：语句最初落在 handle_ddl_statement 的 raw 前缀 match 分支，但
//! plugin 入口 `execute` 第一步就 parse_sql——SNAPSHOT 非法关键字恒
//! ParserError，分支永不可达（死代码冒充功能，已删）。修法 = parse 前
//! 拦截（plugin.rs 顶部，与 mcp handle_sql_post 的 try_handle_snapshot_table
//! 同语义双入口）。本测锁 plugin 路径真可达。

#![cfg(feature = "sql-compat")]

use pks_db::engine::PksDbBuilder;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::PksDb;

fn users_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// plugin 路径：SNAPSHOT TABLE 可达、带 AS 名登记、水位可回放。
#[tokio::test]
async fn snapshot_table_plugin_path_reachable() {
    let dir = tempfile::tempdir().unwrap();
    let db = PksDbBuilder::persistent(dir.path().join("plug"))
        .build()
        .expect("build");
    db.create_table(users_entity()).expect("create_table");

    // 首行写入（plugin 基本转译 INSERT——plugin 路径自身能力，同时给首代基线供数据；
    // RBAC fail-closed：DML 需 super_admin scope——scope_with_auth 本身接 Future）
    let plugin0 = pks_db::sql_compat::SqlCompatPlugin::new(std::sync::Arc::new(db.clone()));
    let resp = pks_db::auth::principal_context::scope_with_auth(
        Some(pks_db::auth::Principal::super_admin("plug-test")),
        None,
        plugin0.execute("INSERT INTO users (id, name) VALUES (1, 'Alice')"),
    )
    .await;
    assert!(resp.success, "insert: {:?}", resp.message);

    let plugin = pks_db::sql_compat::SqlCompatPlugin::new(std::sync::Arc::new(db.clone()));

    // 无表名：显式拒绝（非 ParserError——死分支时代的实际行为是 parse 报错）
    let resp = plugin.execute("SNAPSHOT TABLE").await;
    assert!(!resp.success, "无表名应拒绝");
    assert!(
        resp.message.as_deref().unwrap_or_default().contains("table name"),
        "拒绝消息指向表名: {:?}",
        resp.message
    );

    // 基本形态（大小写混合 + 分号）
    let resp = plugin.execute("snapshot table users;").await;
    assert!(resp.success, "plugin 路径应可达: {:?}", resp.message);
    let msg = resp.message.as_deref().unwrap_or_default();
    assert!(msg.contains("commit watermark = "), "返回水位: {msg}");

    // AS 名形态
    let resp = plugin.execute("SNAPSHOT TABLE users AS daily").await;
    assert!(resp.success, "AS 名形态: {:?}", resp.message);
    let gens = db.snapshot_generations("users").await.expect("gens");
    assert_eq!(gens.len(), 2, "两代（匿名 + daily）");
    assert_eq!(
        gens.iter().filter(|g| g.name.as_deref() == Some("daily")).count(),
        1
    );

    // 水位回放：TIMESTAMP AS OF 走 router 轴（plugin 单语句路径的 SELECT
    // 由 router 面 e2e 覆盖，此处只验 plugin 返回的水位真实可用）
    let wm: u64 = msg
        .split("commit watermark = ")
        .nth(1)
        .and_then(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok())
        .expect("水位可解析");
    let view = db.scan_table_as_of("users", wm).await.expect("as of");
    assert!(!view.is_empty(), "水位视图非空（首代含建表后写入的行）");
}
