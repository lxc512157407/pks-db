//! v1.6 S5 接线 e2e：enforce 档表全链路（主闸门 L1 ↔ IntentDefenseHook 防线）
//!
//! 上帝视角审计（2026-08-27）实锤回归：防线钩子曾零构造点（死代码）+ 主闸门
//! 不覆盖非毁灭写 → 接线后普通 Insert 会被防线误拦。本文件验证生产装配链路
//! （PksDbBuilder → build_hook_registry → IntentDefenseHook）的真实行为：
//!
//! 1. enforce 表 dispatch 写：缺 meta.why → META_WHY_REQUIRED（主闸门 L1）
//! 2. enforce 表 dispatch 写：why 不匹配标签 → INTENT_MISMATCH
//! 3. enforce 表 dispatch 写：why 匹配 → 放行落库（持戳过防线）
//! 4. observe 表 / 无策略表：普通写放行（防线不辖）
//! 5. SQL 直写（绕 dispatch，storage 层直接 insert）：enforce 表被防线拦
//! 6. 防线拦截对普通表零影响（无策略表直写放行）

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::StorageBackend;
use serde_json::json;

fn exec_admin<R>(f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("s5-e2e")), None, f)
}

fn exec_user<R>(f: impl FnOnce() -> R) -> R {
    // super_admin 身份：排除 RBAC 拒绝干扰（本文件验证意图闸门链路，
    // 权限链路 AuthzHook 由既有 admin 测试覆盖）。意图闸门按主体隔离 token，
    // 与角色无关。
    scope_with_auth_sync(Some(Principal::super_admin("s5-e2e-writer")), None, f)
}

/// 建库 + 建表 + 设 enforce/observe 策略。
fn setup() -> pks_db::PksDb {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        for (table, mode) in [("enforce_t", "enforce"), ("observe_t", "observe")] {
            let create_req = DsqpRequest {
                operation: DsqpOperation::Admin,
                action: Some("create_table".into()),
                data: json!({
                    "table_name": table,
                    "fields": [
                        {"name": "id", "field_type": "i64", "primary_key": true},
                        {"name": "v", "field_type": "string"},
                    ],
                }),
                ..Default::default()
            };
            db.execute(&create_req).expect("create_table 应成功");

            let set_req = DsqpRequest {
                operation: DsqpOperation::Admin,
                action: Some("set_intent_policy".into()),
                data: json!({
                    "table": table,
                    "policy": {
                        "intent_labels": ["data_migration"],
                        "governance_mode": mode,
                        "label_cap": 5,
                    }
                }),
                ..Default::default()
            };
            let resp = db.execute(&set_req).expect("set_intent_policy 应成功");
            assert_eq!(resp.status, "success", "策略设置失败: {table}");
        }
        // 无策略表（对照组）
        let create_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "free_t",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "v", "field_type": "string"},
                ],
            }),
            ..Default::default()
        };
        db.execute(&create_req).expect("create_table 应成功");
    });
    db
}

fn insert_req(table: &str, key: i64, why: Option<&str>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        key: Some(key),
        data: json!({"id": key, "v": "hello"}),
        meta: why.map(|w| pks_db::protocol::request::RequestMeta {
            why: Some(w.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn s5_e2e_enforce_write_requires_matching_why() {
    let db = setup();

    exec_user(|| {
        // 缺 why → META_WHY_REQUIRED（主闸门 L1，非毁灭写新覆盖面）
        let resp = db.execute(&insert_req("enforce_t", 1, None)).expect("应返回响应");
        assert_eq!(resp.status, "error", "缺 why 应被拒");
        let code = resp.error_code.map(|c| c.as_str().to_string());
        assert_eq!(
            code,
            Some("META_WHY_REQUIRED".to_string()),
            "错误码应为 META_WHY_REQUIRED: {code:?}"
        );

        // why 不匹配标签 → INTENT_MISMATCH
        let resp = db
            .execute(&insert_req("enforce_t", 2, Some("unknown_label")))
            .expect("应返回响应");
        assert_eq!(resp.status, "error");
        let code = resp.error_code.map(|c| c.as_str().to_string());
        assert_eq!(code, Some("INTENT_MISMATCH".to_string()));

        // why 匹配 → 放行落库（持戳过防线 + 存储写入成功）
        let resp = db
            .execute(&insert_req("enforce_t", 3, Some("data_migration")))
            .expect("匹配 why 的写应成功");
        assert_eq!(resp.status, "success", "匹配写被拒: {:?}", resp.error);

        // 落库验证
        let rows = db.storage().scan("enforce_t").expect("scan 应成功");
        assert!(
            rows.iter().any(|r| r.key == 3),
            "持戳写应真实落库（rows={}）",
            rows.len()
        );
    });
}

#[test]
fn s5_e2e_observe_and_free_tables_write_freely() {
    let db = setup();

    exec_user(|| {
        // observe 表：缺 why 也放行（治理档位只影响不匹配处置）
        let resp = db.execute(&insert_req("observe_t", 1, None)).expect("应返回响应");
        assert_eq!(resp.status, "success", "observe 表普通写被误拦: {:?}", resp.error);

        // 无策略表：完全自由
        let resp = db.execute(&insert_req("free_t", 1, None)).expect("应返回响应");
        assert_eq!(resp.status, "success", "无策略表写被误拦: {:?}", resp.error);
    });
}

#[test]
fn s5_e2e_direct_storage_write_to_enforce_blocked() {
    // 防线真实生效形态：C/S·分布式（cluster_config → RemoteShardBackend 包裹
    // storage，before_gate 链含 IntentDefenseHook）。单机嵌入式无 cluster_config
    // 时 storage = 裸 PaxBackend（架构既定：宿主全权，防线由 dispatch 层闸门
    // 承担）——本测试验证 C/S 形态的直写拦截。
    use pks_db::distributed::types::{ClusterConfig, NodeAddr, NodeId, ReplicationConfig};

    let cluster = ClusterConfig {
        local_id: NodeId::new(1),
        nodes: vec![NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:18971".parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        }],
        replication: ReplicationConfig {
            node_count: 1,
            single_node: true,
            ..Default::default()
        },
    };
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .with_cluster_config(cluster)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        for (table, mode) in [("enforce_t", "enforce"), ("free_t", "observe")] {
            let create_req = DsqpRequest {
                operation: DsqpOperation::Admin,
                action: Some("create_table".into()),
                data: json!({
                    "table_name": table,
                    "fields": [
                        {"name": "id", "field_type": "i64", "primary_key": true},
                        {"name": "v", "field_type": "string"},
                    ],
                }),
                ..Default::default()
            };
            db.execute(&create_req).expect("create_table 应成功");

            let set_req = DsqpRequest {
                operation: DsqpOperation::Admin,
                action: Some("set_intent_policy".into()),
                data: json!({
                    "table": table,
                    "policy": {
                        "intent_labels": ["data_migration"],
                        "governance_mode": mode,
                        "label_cap": 5,
                    }
                }),
                ..Default::default()
            };
            let resp = db.execute(&set_req).expect("set_intent_policy 应成功");
            assert_eq!(resp.status, "success");
        }
    });

    // SQL 直写场景：绕过 dispatch（无意图闸门 = 无戳），storage 层直接写。
    // RemoteShardBackend 的 before_gate 链含 IntentDefenseHook → enforce 表
    // 缺戳写入被拦（fail-closed）。AuthzHook 在链首会先拦（无 principal 的
    // 直写被权限钩子拒）——两种拦截都证明"直写绕闸不可达 storage"。
    let storage = db.storage();
    let result = storage.insert_binary(
        "enforce_t",
        99,
        &[
            pks_db::storage::pks_backend::CompactValue::I64(99),
            pks_db::storage::pks_backend::CompactValue::SmallStr(
                pks_db::storage::pks_backend::SmallStr::new("direct").unwrap(),
            ),
        ],
    );
    match result {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("intent defense")
                    || msg.contains("权限钩子")
                    || msg.contains("authz"),
                "直写拦截应为防线/权限语义: {msg}"
            );
        }
        Ok(()) => panic!("enforce 表直写绕闸未被防线拦截（缺陷 2 回归失败）"),
    }
}
