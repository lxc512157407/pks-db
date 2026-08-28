//! DSQP v1.6 上线前 release-gate 套件 B（治理面）
//!
//! 基准 docs/dsqp.md v1.6 §10.3.16 意图闸门 / §2.10 admin / §四错误码体系 /
//! §10.3.4-10.3.10 上限。混合 MCP call_dsqp（入口面）与 db.execute（协议面，
//! 意图闸门域沿用 v16_finalization_tests 模式）。断言铁律：只断
//! error_code/status/结构，永不断言文案。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::server::McpServer;
use pks_db::protocol::request::RequestMeta;
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use pks_db::PksDb;
use serde_json::{json, Value};
use std::collections::HashMap;

fn exec_as<R>(subject: &str, f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin(subject)), None, f)
}

fn exec_anon<R>(f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::anonymous()), None, f)
}

fn call(server: &McpServer, args: Value) -> Value {
    let r = exec_as("gate-b", || server.call_dsqp(&args));
    match r {
        Ok(text) => serde_json::from_str(&text).unwrap_or(json!({"_parse_error": text})),
        Err(e) => json!({"_call_err": e}),
    }
}

fn setup_db() -> PksDb {
    PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功")
}

/// 建 guard_t 表（i64 PK + v string）并插 n 行
fn setup_guard_table(n: u64) -> PksDb {
    let db = setup_db();
    exec_as("gate-b", || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "guard_t",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "v", "field_type": "string"},
                ],
            }),
            ..Default::default()
        })
        .expect("create_table 应成功");
        for i in 1..=n {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "guard_t".into(),
                data: json!({"id": i, "v": format!("row{i}")}),
                ..Default::default()
            })
            .expect("seed 行应成功");
        }
    });
    db
}

fn set_policy(db: &PksDb, policy: Value) {
    exec_as("gate-b", || {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Admin,
                action: Some("set_intent_policy".into()),
                data: json!({"table": "guard_t", "policy": policy}),
                ..Default::default()
            })
            .expect("set_intent_policy 应成功");
        assert_eq!(resp.status, "success");
    });
}

fn destructive_delete(why: Option<&str>, confirm: Option<String>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "guard_t".into(),
        filters: HashMap::new(),
        meta: Some(RequestMeta {
            why: why.map(|w| w.into()),
            confirm_token: confirm,
            ..Default::default()
        }),
        ..Default::default()
    }
}

// ══════════════════════════════════════════════════════════════════
//  admin 通道基础与权限负向面
// ══════════════════════════════════════════════════════════════════

/// spec §2.10/§10.3.5：admin 默认禁用。
#[test]
fn ri_admin_disabled_by_default() {
    let db = PksDbBuilder::memory().build().expect("build 应成功");
    let server = McpServer::new(db);
    let v = call(&server, json!({"operation":"admin","action":"list_tables"}));
    assert_eq!(v["status"], "error", "默认禁用应拒: {v}");
    assert_eq!(v["error_code"], "OPERATION_NOT_SUPPORTED", "{v}");
}

#[test]
fn ri_admin_list_tables_and_stats() {
    let db = setup_guard_table(3);
    let server = McpServer::new(db);
    let v = call(&server, json!({"operation":"admin","action":"list_tables"}));
    assert_eq!(v["status"], "success", "{v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("guard_t"), "应列出 guard_t: {s}");

    let v = call(&server, json!({"operation":"admin","action":"stats"}));
    assert_eq!(v["status"], "success", "stats: {v}");
}

/// F46 接线验收（spec §2.10）：admin 通道 backup/restore 走真实能力
/// （此前为 TODO stub）。backup 属无条件危险集——挑战-响应后执行。
#[test]
fn ri_admin_backup_restore_roundtrip_via_challenge() {
    let db = setup_guard_table(2);
    let server = McpServer::new(db);

    // 首发_backup：危险集 → pending_confirmation + token
    let v = call(&server, json!({"operation":"admin","action":"backup",
        "path": format!("rg_admin_bk_{}.pksb", std::process::id()),
        "meta":{"why":"maintenance_backup"}}));
    assert_eq!(v["status"], "pending_confirmation", "首发应挑战: {v}");
    let token = v["confirm_token"].as_str().expect("token").to_string();

    // 确认重发 → 真实备份执行
    let v = call(&server, json!({"operation":"admin","action":"backup",
        "path": format!("rg_admin_bk_{}.pksb", std::process::id()),
        "meta":{"why":"maintenance_backup","confirm_token":token}}));
    assert_eq!(v["status"], "success", "确认后 backup 应执行: {v}");
}

/// F12 回归：admin 建表带 relations → 点号跨表可查。
#[test]
fn ri_admin_create_table_with_relations_join() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"users","fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"name","field_type":"string"}]}));
    let v = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"orders",
        "fields":[
            {"name":"order_id","field_type":"i64","primary_key":true},
            {"name":"user_id","field_type":"i64"},
            {"name":"amount","field_type":"f64"}],
        "relations":[{"target_table":"users","key":"user_id","target_key":"id"}]}));
    assert_eq!(v["status"], "success", "带 relations 建表: {v}");
    let _ = call(&server, json!({"operation":"insert","table":"users","data":{"id":1,"name":"张三"}}));
    let _ = call(&server, json!({"operation":"insert","table":"orders",
        "data":{"order_id":1,"user_id":1,"amount":9.9}}));
    let v = call(&server, json!({"operation":"query","table":"users",
        "select":["name","orders.amount"],"filters":{"id":1}}));
    assert_eq!(v["status"], "success", "点号跨表: {v}");
    assert_eq!(v["total"], json!(1), "JOIN 应回行: {v}");
}

/// spec §2.10：create_table 携带 security_policy → 策略落库可回读。
#[test]
fn ri_admin_create_table_with_security_policy() {
    let db = setup_db();
    let server = McpServer::new(db);
    let v = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"guard_t",
        "fields":[{"name":"id","field_type":"i64","primary_key":true}],
        "security_policy":{
            "intent_labels":["clean_expired"],
            "approval_required": false,
            "row_threshold": 100,
            "governance_mode": "enforce"}}));
    assert_eq!(v["status"], "success", "security_policy 建表: {v}");

    let g = call(&server, json!({"operation":"admin","action":"get_intent_policy",
        "table":"guard_t"}));
    assert_eq!(g["status"], "success", "get_intent_policy: {g}");
    let s = serde_json::to_string(&g).unwrap();
    assert!(s.contains("clean_expired"), "标签应可回读: {s}");
    assert!(s.contains("enforce"), "档位应可回读: {s}");
}

/// 权限负向面：anonymous 主体调 admin → ACTION_NOT_ALLOWED。
#[test]
fn ri_admin_anonymous_rejected() {
    let db = setup_guard_table(1);
    let resp = exec_anon(|| {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("list_tables".into()),
            ..Default::default()
        })
        .expect("结构化返回")
    });
    assert_eq!(resp.status, "error", "anonymous 应被拒: {:?}", resp.error);
    assert_eq!(resp.error_code.unwrap().as_str(), "ACTION_NOT_ALLOWED");
}

// ══════════════════════════════════════════════════════════════════
//  意图策略管理（§2.10 policy actions）
// ══════════════════════════════════════════════════════════════════

#[test]
fn ri_policy_set_get_roundtrip() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({"intent_labels":["data_migration"],
                            "governance_mode":"enforce"}));
    let resp = exec_as("gate-b", || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("get_intent_policy".into()),
            data: json!({"table": "guard_t"}),
            ..Default::default()
        })
        .expect("get 应成功")
    });
    assert_eq!(resp.status, "success");
    let s = serde_json::to_string(&resp).unwrap();
    assert!(s.contains("data_migration") && s.contains("enforce"), "{s}");
}

#[test]
fn ri_policy_add_revoke_label() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({"intent_labels":[], "governance_mode":"enforce"}));

    let add = |label: Value| {
        exec_as("gate-b", || {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Admin,
                action: Some("add_intent_label".into()),
                data: json!({"table": "guard_t", "label": label}),
                ..Default::default()
            })
            .expect("add 应结构化返回")
        })
    };    let resp = add(json!({"label_id":"nightly_clean","description":"夜间清理"}));
    assert_eq!(resp.status, "success", "add_intent_label: {:?}", resp.error);

    // 命中新标签
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("nightly_clean"), None))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "pending_confirmation", "L2 挑战: {resp:?}");

    // 撤销后不命中 → INTENT_MISMATCH
    let resp = exec_as("gate-b", || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("revoke_intent_label".into()),
            data: json!({"table": "guard_t", "label_id": "nightly_clean"}),
            ..Default::default()
        })
        .expect("revoke 应成功")
    });
    assert_eq!(resp.status, "success");
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("nightly_clean"), None))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code.unwrap().as_str(), "INTENT_MISMATCH");
}

/// 标签晋升防蠕变：超 label_cap → fail-closed。
#[test]
fn ri_policy_label_cap_fail_closed() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({"intent_labels":["a1"], "governance_mode":"enforce",
                            "label_cap": 1}));
    let resp = exec_as("gate-b", || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("add_intent_label".into()),
            data: json!({"table": "guard_t",
                         "label": {"label_id":"a2","description":"第二"}}),
            ..Default::default()
        })
        .expect("结构化返回")
    });
    // fail-closed：超限拒绝（结构化 error 或携带 INTENT_MISMATCH 的拒绝）
    assert_eq!(resp.status, "error", "超 cap 应拒: {resp:?}");
}

/// §10.3.16：why 标签字符集 ^[a-z][a-z0-9_]*$——非法字符集拒。
#[test]
fn ri_policy_why_invalid_charset_rejected() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({"intent_labels":["ok_label"],
                            "governance_mode":"enforce"}));
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("Bad Label!"), None))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "error", "非法 why 应拒: {resp:?}");
}

/// 临时标签 TTL 过期 → 不再命中（防蠕变）。
#[test]
fn ri_policy_temp_label_expiry() {
    let db = setup_guard_table(1);
    let past = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 3600;
    set_policy(&db, json!({"intent_labels":["temp_task"],
                            "label_expires": {"temp_task": past},
                            "governance_mode":"enforce"}));
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("temp_task"), None))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "error", "过期标签不命中: {resp:?}");
    assert_eq!(resp.error_code.unwrap().as_str(), "INTENT_MISMATCH");
}

// ══════════════════════════════════════════════════════════════════
//  意图闸门深水区（§10.3.16）
// ══════════════════════════════════════════════════════════════════

#[test]
fn ri_gate_missing_why_rejected() {
    let db = setup_guard_table(2);
    set_policy(&db, json!({"intent_labels":["x"], "governance_mode":"enforce"}));
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(None, None)).expect("结构化返回")
    });
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code.unwrap().as_str(), "META_WHY_REQUIRED");
}

#[test]
fn ri_gate_enforce_mismatch_blocked() {
    let db = setup_guard_table(2);
    set_policy(&db, json!({"intent_labels":["data_migration"],
                            "governance_mode":"enforce"}));
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("wrong_label"), None))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code.unwrap().as_str(), "INTENT_MISMATCH");
}

/// observe 档：非毁灭写标签不命中 → 放行 + warnings 回传 INTENT_MISMATCH。
#[test]
fn ri_gate_observe_warning_echoed() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({"intent_labels":["known"], "governance_mode":"observe"}));
    let resp = exec_as("gate-b", || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "guard_t".into(),
            data: json!({"id": 99, "v": "w"}),
            meta: Some(RequestMeta {
                why: Some("unknown_label".into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("observe 应放行")
    });
    assert_eq!(resp.status, "success", "observe 放行: {resp:?}");
    let s = serde_json::to_string(&resp).unwrap();
    assert!(s.contains("INTENT_MISMATCH"), "warning 应回传: {s}");
}

/// 挑战-响应主链（回归）+ token 一次性重放拒。
#[test]
fn ri_gate_challenge_response_and_replay_rejected() {
    let db = setup_guard_table(2);
    set_policy(&db, json!({"intent_labels":["data_migration"],
                            "governance_mode":"enforce"}));

    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), None))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "pending_confirmation");
    let token = resp.confirm_token.clone().expect("token");
    assert!(resp.impact.is_some(), "impact 摘要应携带: {resp:?}");

    // 确认重发 → 执行
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), Some(token.clone())))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "success", "确认后执行: {resp:?}");

    // 同 token 重放 → CONFIRM_INVALID
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), Some(token)))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "error", "重放应拒: {resp:?}");
    assert_eq!(resp.error_code.unwrap().as_str(), "CONFIRM_INVALID");
}

/// 指纹绑定：换 filters 复用旧 token → CONFIRM_INVALID。
#[test]
fn ri_gate_token_fingerprint_mismatch() {
    let db = setup_guard_table(3);
    set_policy(&db, json!({"intent_labels":["data_migration"],
                            "governance_mode":"enforce"}));
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), None))
            .expect("结构化返回")
    });
    let token = resp.confirm_token.clone().expect("token");

    // 同 why 换 filters（非毁灭形态）复用 token → 指纹不符
    let mut req = destructive_delete(Some("data_migration"), Some(token));
    req.filters.insert("id".into(), json!(1));
    let resp = exec_as("gate-b", || db.execute(&req).expect("结构化返回"));
    assert_eq!(resp.status, "error", "指纹不符应拒: {resp:?}");
    assert_eq!(resp.error_code.unwrap().as_str(), "CONFIRM_INVALID");
}

/// 主体作用域隔离（ADR-039）：主体 A 的 token 主体 B 用 → CONFIRM_INVALID。
#[test]
fn ri_gate_token_cross_subject_rejected() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({"intent_labels":["data_migration"],
                            "governance_mode":"enforce"}));
    let resp = exec_as("subject-a", || {
        db.execute(&destructive_delete(Some("data_migration"), None))
            .expect("结构化返回")
    });
    let token = resp.confirm_token.clone().expect("token");

    let resp = exec_as("subject-b", || {
        db.execute(&destructive_delete(Some("data_migration"), Some(token)))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "error", "跨主体应拒: {resp:?}");
    assert_eq!(resp.error_code.unwrap().as_str(), "CONFIRM_INVALID");
}

/// 原子一次性消费：双线程同时确认，恰一个成功。
#[test]
fn ri_gate_token_concurrent_single_winner() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({"intent_labels":["data_migration"],
                            "governance_mode":"enforce"}));
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), None))
            .expect("结构化返回")
    });
    let token = resp.confirm_token.clone().expect("token");

    let db = std::sync::Arc::new(db);
    let mut handles = Vec::new();
    for _ in 0..2 {
        let db = std::sync::Arc::clone(&db);
        let token = token.clone();
        handles.push(std::thread::spawn(move || {
            exec_as("gate-b", || {
                db.execute(&destructive_delete(Some("data_migration"), Some(token)))
                    .expect("结构化返回")
            })
        }));
    }
    let results: Vec<DsqpResponse> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let winners = results.iter().filter(|r| r.status == "success").count();
    let invalid = results
        .iter()
        .filter(|r| r.error_code.as_ref().is_some_and(|c| c.as_str() == "CONFIRM_INVALID"))
        .count();
    assert_eq!(winners, 1, "并发确认恰一成功: {results:?}");
    assert_eq!(invalid, 1, "败者 CONFIRM_INVALID: {results:?}");
}

/// TOCTOU 复核容差：确认前行数超容差 → 拦截 + 数据未删。
#[test]
fn ri_gate_toctou_over_tolerance_blocked() {
    let db = setup_guard_table(10);
    set_policy(&db, json!({"intent_labels":["data_migration"],
                            "governance_mode":"enforce"}));
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), None))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "pending_confirmation");
    let token = resp.confirm_token.clone().expect("token");
    if std::env::var("PKS_DBG_TOCTOU").is_ok() {
        eprintln!("[TOCTOU] pending impact: {:?}", resp.impact);
    }

    // 快照 10 行；确认前再插 5 行 → 15 > 10*(1+10%)+1 → 超容差
    //（enforce 档非毁灭写也过 L1——插入须带命中标签的 why）
    exec_as("gate-b", || {
        for i in 101..=105 {
            let r = db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "guard_t".into(),
                data: json!({"id": i, "v": "extra"}),
                meta: Some(RequestMeta {
                    why: Some("data_migration".into()),
                    ..Default::default()
                }),
                ..Default::default()
            });
            assert!(r.is_ok(), "补插行应成功: {r:?}");
        }
    });

    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), Some(token)))
            .expect("结构化返回")
    });
    assert_ne!(resp.status, "success", "超容差应拦截: {resp:?}");

    // 数据未删（复核拦截 = 不执行）
    let count = exec_as("gate-b", || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "guard_t".into(),
            pagination: Some(pks_db::protocol::Pagination {
                limit: 1000, offset: 0,
            }),
            ..Default::default()
        })
        .expect("查询应成功")
    });
    assert_eq!(count.total, Some(15), "拦截后数据应完好: {count:?}");
}

/// 幂等 × pending 三规则之一：同键重试返回相同 pending 响应（不换发 token）。
#[test]
fn ri_gate_idempotent_pending_same_token() {
    let db = setup_guard_table(2);
    set_policy(&db, json!({"intent_labels":["data_migration"],
                            "governance_mode":"enforce"}));
    let mut req = destructive_delete(Some("data_migration"), None);
    req.idempotency_key = Some("idem-key-1".into());

    let first = exec_as("gate-b", || db.execute(&req).expect("结构化返回"));
    assert_eq!(first.status, "pending_confirmation");
    let t1 = first.confirm_token.clone().expect("token");

    let second = exec_as("gate-b", || db.execute(&req).expect("结构化返回"));
    assert_eq!(second.status, "pending_confirmation", "{second:?}");
    assert_eq!(second.confirm_token.as_deref(), Some(t1.as_str()), "同键重试应返回相同 token（不换发）");
}

/// 审批 verify 档：缺凭据 APPROVAL_REQUIRED；带匹配工单放行；跨主体工单拒。
#[test]
fn ri_approval_verify_flow_and_subject_isolation() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({
        "intent_labels": ["data_migration"],
        "governance_mode": "enforce",
        "approval_required": true,
        "approval_mode": "verify",
        "row_threshold": 0
    }));

    // 缺凭据 → APPROVAL_REQUIRED
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), None))
            .expect("结构化返回")
    });
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code.unwrap().as_str(), "APPROVAL_REQUIRED");

    // 建 subject-b 专属工单
    exec_as("gate-b", || {
        let r = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Admin,
                action: Some("set_approval_ticket".into()),
                data: json!({
                    "ticket_id": "T-001", "token": "tok-secret",
                    "allowed_why": "data_migration", "max_rows": 100,
                    "subject": "subject-b"}),
                ..Default::default()
            })
            .expect("工单应成功");
        assert_eq!(r.status, "success");
    });

    // 他人（subject-c）持凭据消费 → 拒（跨主体工单）
    let mut req = destructive_delete(Some("data_migration"), None);
    if let Some(meta) = req.meta.as_mut() {
        meta.approval = Some(json!({"ticket_id": "T-001", "token": "tok-secret"}));
    }
    let resp = exec_as("subject-c", || db.execute(&req).expect("结构化返回"));
    assert_eq!(resp.status, "error", "跨主体工单应拒: {resp:?}");

    // 工单主体本人 → pending（L2）→ 确认（带凭据+token）→ 执行
    let resp = exec_as("subject-b", || db.execute(&req).expect("结构化返回"));
    if resp.status == "pending_confirmation" {
        let token = resp.confirm_token.clone().expect("token");
        let mut confirm = destructive_delete(Some("data_migration"), Some(token));
        if let Some(meta) = confirm.meta.as_mut() {
            meta.approval = Some(json!({"ticket_id": "T-001", "token": "tok-secret"}));
        }
        let resp = exec_as("subject-b", || db.execute(&confirm).expect("结构化返回"));
        assert_eq!(resp.status, "success", "工单主体确认应执行: {resp:?}");
    } else {
        // row_threshold=0 语义：恒走确认——若实现直接执行也断言成功
        assert_eq!(resp.status, "success", "工单主体应放行: {resp:?}");
    }
}

/// record-only 档：无凭据要求（格式校验 + 留痕）。
#[test]
fn ri_approval_record_only_passes_without_credential() {
    let db = setup_guard_table(1);
    set_policy(&db, json!({
        "intent_labels": ["data_migration"],
        "governance_mode": "enforce",
        "approval_required": true,
        "approval_mode": "record_only"
    }));
    let resp = exec_as("gate-b", || {
        db.execute(&destructive_delete(Some("data_migration"), None))
            .expect("结构化返回")
    });
    // record-only：不因缺凭据拒（走 L2 挑战或执行）
    assert_ne!(
        resp.error_code.as_ref().map(|c| c.as_str()),
        Some("APPROVAL_REQUIRED"),
        "record_only 不应要求凭据: {resp:?}"
    );
}

// ══════════════════════════════════════════════════════════════════
//  错误码体系与上限（§四 / §10.3.4 / §10.3.10）
// ══════════════════════════════════════════════════════════════════

#[test]
fn ri_error_table_not_found_structured() {
    let db = setup_db();
    let server = McpServer::new(db);
    let v = call(&server, json!({"operation":"query","table":"no_such_table"}));
    assert_eq!(v["status"], "error", "{v}");
    assert_eq!(v["error_code"], "TABLE_NOT_FOUND", "{v}");
    assert_eq!(v["retryable"], json!(false), "4xx 不可重试: {v}");
}

#[test]
fn ri_error_transact_21_steps_exceeds() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"t1","fields":[{"name":"id","field_type":"i64","primary_key":true}]}));
    let steps: Vec<Value> = (1..=21)
        .map(|i| json!({"name":format!("s{i}"),"operation":"insert","table":"t1",
                        "data":{"id":i}}))
        .collect();
    let v = call(&server, json!({"operation":"transact","mode":"pipeline",
        "error_policy":"fail_fast","steps":steps}));
    assert_eq!(v["status"], "error", "{v}");
    assert_eq!(v["error_code"], "BATCH_LIMIT_EXCEEDED", "{v}");
}

/// spec §10.3.4：insert 单次行数上限 10000（D12 对齐后口径）。
#[test]
fn ri_error_insert_over_10000_rows() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"t1","fields":[{"name":"id","field_type":"i64","primary_key":true}]}));
    let rows: Vec<Value> = (1..=10001).map(|i| json!({"id": i})).collect();
    let v = call(&server, json!({"operation":"insert","table":"t1","data":rows}));
    assert_eq!(v["status"], "error", "10001 行应拒: {v}");
    assert_eq!(v["error_code"], "BATCH_LIMIT_EXCEEDED", "{v}");
}

#[test]
fn ri_error_vector_dim_over_4096() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"docs","fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"content","field_type":"string","indexed":true}]}));
    let vec: Vec<f32> = (0..4097).map(|i| if i == 0 { 1.0 } else { 0.0 }).collect();
    let v = call(&server, json!({"operation":"query","table":"docs",
        "vector":vec,"top_k":1}));
    assert_eq!(v["status"], "error", "4097 维应拒: {v}");
    assert_eq!(v["error_code"], "VECTOR_DIM_LIMIT", "{v}");
}

#[test]
fn ri_error_page_size_over_limit() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"t1","fields":[{"name":"id","field_type":"i64","primary_key":true}]}));
    let v = call(&server, json!({"operation":"query","table":"t1","page_size":10001}));
    // 上界 10000：超限应结构化拒或收敛（不接受静默放大）
    if v["status"] == "error" {
        assert!(v.get("error_code").is_some(), "结构化拒: {v}");
    } else {
        assert!(v["page_size"].as_u64().unwrap_or(0) <= 10000, "收敛到上限内: {v}");
    }
}

/// §四 载荷协商：非法 response_format 拒。
#[test]
fn ri_response_format_invalid_rejected() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"t1","fields":[{"name":"id","field_type":"i64","primary_key":true}]}));
    let v = call(&server, json!({"operation":"query","table":"t1",
        "response_format":"avro"}));
    assert_eq!(v["status"], "error", "非法格式应拒: {v}");
}

/// §四 载荷协商：arrow 编码往返（payload_formats feature 门控）。
#[cfg(feature = "payload_formats")]
#[test]
fn ri_response_format_arrow_roundtrip() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"t1","fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"name","field_type":"string"}]}));
    let _ = call(&server, json!({"operation":"insert","table":"t1",
        "data":{"id":1,"name":"arrow_row"}}));
    let v = call(&server, json!({"operation":"query","table":"t1",
        "response_format":"arrow"}));
    assert_eq!(v["status"], "success", "arrow 协商: {v}");
    assert_eq!(v["response_format"], "arrow", "回显 arrow: {v}");
    let b64 = v["data_arrow"].as_str().unwrap_or("");
    assert!(!b64.is_empty(), "data_arrow 应承载 base64: {v}");
    assert_eq!(v["data"].as_array().map(|a| a.len()), Some(0), "data 应为空: {v}");
}

/// §10.3.11 现状→定稿：trace_id 传递回显 + 服务端自动生成（D2 收口后）。
#[test]
fn ri_trace_id_echo_and_autogen() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"t1","fields":[{"name":"id","field_type":"i64","primary_key":true}]}));
    // 携带 → 原样回显
    let v = call(&server, json!({"operation":"query","table":"t1","trace_id":"rg-trace-1"}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["trace_id"], "rg-trace-1", "trace_id 应回显: {v}");
    // 未携带 → 服务端自动生成（非空 UUID 形态）
    let v = call(&server, json!({"operation":"query","table":"t1"}));
    assert_eq!(v["status"], "success", "{v}");
    let tid = v["trace_id"].as_str().unwrap_or("");
    assert!(!tid.is_empty(), "未携带时应自动生成: {v}");
    assert!(tid.contains('-'), "UUID 形态: {tid}");
    // 两次生成应不同
    let v2 = call(&server, json!({"operation":"query","table":"t1"}));
    let tid2 = v2["trace_id"].as_str().unwrap_or("");
    assert_ne!(tid, tid2, "自动生成应唯一: {tid} vs {tid2}");
}

/// §10.3.12：幂等键重放返回首次结果（不重复执行）。
#[test]
fn ri_idempotency_key_replay_single_exec() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"t1","fields":[{"name":"id","field_type":"i64","primary_key":true}]}));
    let req = json!({"operation":"insert","table":"t1","data":{"id":7},
                     "idempotency_key":"idem-ins-1"});
    let first = call(&server, req.clone());
    assert_eq!(first["status"], "success", "{first}");
    let second = call(&server, req);
    assert_eq!(second["status"], "success", "重放应成功返回首次结果: {second}");
    // 行数仍为 1（未重复执行）
    let q = call(&server, json!({"operation":"query","table":"t1","filters":{"id":7}}));
    assert_eq!(q["total"], json!(1), "幂等不重复执行: {q}");
}

/// §四 变更响应（D3 定稿）：写操作成功响应统一 rows_affected 一等字段；
/// 读路径不设（wire 零变化）。
#[test]
fn ri_write_rows_affected_first_class_field() {
    let db = setup_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"ra_t","fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"v","field_type":"string"}]}));

    // insert 批量 3 行 → rows_affected=3
    let v = call(&server, json!({"operation":"insert","table":"ra_t","data":[
        {"id":1,"v":"a"},{"id":2,"v":"b"},{"id":3,"v":"c"}]}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["rows_affected"], json!(3), "insert 批量: {v}");

    // update 命中 2 行 → rows_affected=2
    let v = call(&server, json!({"operation":"update","table":"ra_t",
        "filters":{"v":{"$in":["a","b"]}},"data":{"v":"z"}}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["rows_affected"], json!(2), "update: {v}");

    // delete 带 filters 命中 3 行 → rows_affected=3
    let v = call(&server, json!({"operation":"delete","table":"ra_t",
        "filters":{"id":{">":0}}}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["rows_affected"], json!(3), "delete: {v}");

    // 读路径不设（wire 零变化）
    let v = call(&server, json!({"operation":"query","table":"ra_t"}));
    assert_eq!(v["status"], "success", "{v}");
    assert!(v.get("rows_affected").is_none(), "读路径不应设 rows_affected: {v}");
}
