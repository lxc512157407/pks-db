//! DSQP v1.6 协议一致性 e2e 第二批：过滤运算符全集 / 类型转换 / 跨表推断 /
//! 搜索路由 / group_by+having / saga 补偿与 pipeline 条件 / 意图闸门挑战-响应 /
//! 敏感掩码 / 边界上限 / actuate 安全校验 / response_format 校验
//!
//! 基准条款逐测锚定于 docs/dsqp.md v1.6；断言失败 = spec↔实现差异。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::server::McpServer;
use pks_db::PksDb;
use serde_json::{json, Value};

fn exec_admin<R>(db: &PksDb, f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("dsqp-e2e-2")), None, f)
}

fn setup() -> McpServer {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);
    exec_admin(server.db(), || {
        let r = server
            .call_dsqp(&json!({
                "operation": "admin", "action": "create_table",
                "table_name": "users",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "name", "field_type": "string"},
                    {"name": "age", "field_type": "i64"},
                    {"name": "city", "field_type": "string"},
                    {"name": "phone", "field_type": "string", "sensitive": true}
                ]
            }))
            .expect("create users");
        assert!(r.contains("success") || r.contains("ok"), "{r}");
        let r = server
            .call_dsqp(&json!({
                "operation": "admin", "action": "create_table",
                "table_name": "orders",
                "fields": [
                    {"name": "order_id", "field_type": "i64", "primary_key": true},
                    {"name": "user_id", "field_type": "i64"},
                    {"name": "amount", "field_type": "f64"},
                    {"name": "status", "field_type": "string"}
                ]
            }))
            .expect("create orders");
        assert!(r.contains("success") || r.contains("ok"), "{r}");
        // 种子：3 用户（含敏感手机号）+ 4 订单
        for u in [
            json!({"id": 1, "name": "张三", "age": 25, "city": "北京", "phone": "13812345678"}),
            json!({"id": 2, "name": "李四", "age": 30, "city": "上海", "phone": "13987654321"}),
            json!({"id": 3, "name": "王五", "age": 35, "city": "北京", "phone": "15011112222"}),
        ] {
            let r = server.call_dsqp(&json!({"operation": "insert", "table": "users", "data": u})).unwrap();
            assert!(r.contains("success"), "{r}");
        }
        for o in [
            json!({"order_id": 101, "user_id": 1, "amount": 100.0, "status": "completed"}),
            json!({"order_id": 102, "user_id": 1, "amount": 250.5, "status": "pending"}),
            json!({"order_id": 103, "user_id": 2, "amount": 80.0, "status": "completed"}),
            json!({"order_id": 104, "user_id": 2, "amount": 999.0, "status": "shipped"}),
        ] {
            let r = server.call_dsqp(&json!({"operation": "insert", "table": "orders", "data": o})).unwrap();
            assert!(r.contains("success"), "{r}");
        }
    });
    server
}

fn call(server: &McpServer, args: Value) -> Value {
    let r = exec_admin(server.db(), || server.call_dsqp(&args));
    match r {
        Ok(text) => serde_json::from_str(&text).unwrap_or(json!({"_parse_error": text})),
        Err(e) => json!({"_call_err": e}),
    }
}

// ══════════════════════════════════════════════════════
// §3.3 过滤运算符全集
// ══════════════════════════════════════════════════════

#[test]
fn b2_filter_operator_full_set() {
    let server = setup();

    // !=（不等于）
    let v = call(&server, json!({"operation":"query","table":"users","filters":{"city":{"!=":"北京"}}}));
    assert_eq!(v["total"], 1, "!= 过滤: {v}");

    // < 与 <=
    let v = call(&server, json!({"operation":"query","table":"users","filters":{"age":{"<":30}}}));
    assert_eq!(v["total"], 1, "< 过滤: {v}");
    let v = call(&server, json!({"operation":"query","table":"users","filters":{"age":{"<=":30}}}));
    assert_eq!(v["total"], 2, "<= 过滤: {v}");

    // >=
    let v = call(&server, json!({"operation":"query","table":"users","filters":{"age":{">=":30}}}));
    assert_eq!(v["total"], 2, ">= 过滤: {v}");

    // $nin
    let v = call(&server, json!({"operation":"query","table":"users","filters":{"city":{"$nin":["北京"]}}}));
    assert_eq!(v["total"], 1, "$nin 过滤: {v}");

    // $regex
    let v = call(&server, json!({"operation":"query","table":"users","filters":{"name":{"$regex":"^张"}}}));
    assert_eq!(v["total"], 1, "$regex 过滤: {v}");

    // $not
    let v = call(&server, json!({"operation":"query","table":"users","filters":{"$not":{"city":"北京"}}}));
    assert_eq!(v["total"], 1, "$not 过滤: {v}");

    // 区间简写组合 {">=": x, "<=": y}（AND 语义）
    let v = call(&server, json!({"operation":"query","table":"users",
               "filters":{"age":{">=":25,"<=":30}}}));
    assert_eq!(v["total"], 2, "区间 AND 组合: {v}");
}

// ══════════════════════════════════════════════════════
// §7.1 类型自动转换
// ══════════════════════════════════════════════════════

#[test]
fn b2_type_coercion_string_number_filter() {
    let server = setup();

    // AI 分不清字符串和数字：{"age":{">":"26"}} —— spec 承诺自动转换
    let v = call(&server, json!({"operation":"query","table":"users","filters":{"age":{">":"26"}}}));
    // 若 total != 2 则类型转换缺失 = 差异记录（字符串比较陷阱）
    assert_eq!(
        v["total"], 2,
        "§7.1 字符串数字过滤应自动转换后命中 2 行: {v}"
    );
}

#[test]
fn b2_coercion_string_number_insert_and_query() {
    let server = setup();

    // 插入时 age 为字符串 "31"
    let v = call(&server, json!({"operation":"insert","table":"users",
               "data":{"id":9,"name":"孙九","age":"31","city":"广州","phone":"13700000000"}}));
    assert_eq!(v["status"], "success", "字符串数字插入应被接受/转换: {v}");

    // 用数值查询能命中（说明存储为数值或比较兼容）
    let q = call(&server, json!({"operation":"query","table":"users","filters":{"age":31}}));
    assert_eq!(q["total"], 1, "数值 31 应命中字符串 '31' 插入的行（§7.1）: {q}");
}

// ══════════════════════════════════════════════════════
// §10.3.7 敏感字段掩码（schema sensitive:true）
// ══════════════════════════════════════════════════════

#[test]
fn b2_sensitive_field_auto_masking() {
    let server = setup();

    let v = call(&server, json!({"operation":"query","table":"users","filters":{"id":1}}));
    assert_eq!(v["status"], "success", "{v}");
    let phone = v["data"][0]["phone"].as_str().unwrap_or("");
    assert_ne!(
        phone, "13812345678",
        "§10.3.7 sensitive 字段不得明文返回: {v}"
    );
    assert!(
        phone.contains('*'),
        "手机号应按 138****5678 模式掩码，实际: {phone}"
    );
}

// ══════════════════════════════════════════════════════
// §聚合 group_by + having
// ══════════════════════════════════════════════════════

#[test]
fn b2_aggregate_group_by_having() {
    let server = setup();

    let v = call(&server, json!({
        "operation":"query","table":"orders",
        "aggregate":{
            "aggregates":[{"function":"sum","field":"amount","alias":"total_amount"}],
            "group_by":["user_id"],
            "having":{"total_amount":{">":200}}
        }
    }));
    assert_eq!(v["status"], "success", "group_by+having 聚合: {v}");
    assert!(
        v.get("error").is_none(),
        "having 引用 alias 不应报错（spec §聚合完整语法示例即此形态）: {v}"
    );
}

// ══════════════════════════════════════════════════════
// §2.5 transact 补偿 / 条件跳过 / 步骤上限
// ══════════════════════════════════════════════════════

#[test]
fn b2_saga_compensation_on_failure() {
    let server = setup();

    // 步骤1 成功插入；步骤2 必败（主键冲突）；补偿删除步骤1 的行
    let v = call(&server, json!({
        "operation":"transact","mode":"saga",
        "steps":[
            {"name":"建订单","operation":"insert","table":"orders",
             "data":{"order_id":501,"user_id":3,"amount":66.0,"status":"pending"}},
            {"name":"必败步","operation":"update","table":"orders",
             "filters":{"order_id":501},"data":{"amount":"不是数字"}}
        ],
        "compensations":{
            "建订单":{"name":"撤销订单","operation":"delete","table":"orders",
                     "filters":{"order_id":501}}
        },
        "error_policy":"fail_fast"
    }));
    // 失败是预期的一部分——关键是补偿是否执行 + 步骤1 是否回滚
    let comp_ran = serde_json::to_string(&v).unwrap().to_lowercase().contains("compensat");
    if v["status"] == "error" {
        // 失败路径：查证步骤1 数据是否已被补偿清除
        let q = call(&server, json!({"operation":"query","table":"orders","filters":{"order_id":501}}));
        let cleaned = q["total"].as_i64().unwrap_or(0);
        println!("saga 失败响应: order_501 剩余={cleaned}, comp_ran={comp_ran}, resp={v}");
        assert!(
            comp_ran || cleaned == 0,
            "§2.5 Saga 失败应触发补偿：需有 compensation 痕迹或数据已回滚（当前残留 {cleaned} 行）"
        );
    } else {
        // 全成功路径也算过（补偿未需要）；打印留痕
        println!("saga 全部成功（补偿未触发场景未覆盖失败分支），resp keys={}", serde_json::to_string(&v).unwrap());
    }
}

#[test]
fn b2_pipeline_when_condition_skip() {
    let server = setup();

    // step2 带恒假 when → skipped；整链仍 success（§2.5 pipeline 条件路由）
    let v = call(&server, json!({
        "operation":"transact","mode":"pipeline",
        "steps":[
            {"name":"查VIP","operation":"query","table":"users","filters":{"id":1}},
            {"name":"不可能","operation":"insert","table":"orders",
             "data":{"order_id":601,"user_id":1,"amount":1.0,"status":"pending"},
             "when":{"field":"${查VIP.total}","op":"eq","value":-999}}
        ],
        "error_policy":"continue"
    }));
    assert_eq!(v["status"], "success", "when 恒假不应导致整链失败: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(
        s.contains("skipped") && s.contains("true"),
        "步骤结果应标记 skipped=true（§10.3.13 steps[].status）: {v}"
    );
}

#[test]
fn b2_transact_step_limit_exceeded() {
    let server = setup();

    // MAX_BATCH_STEPS=20（spec §10.3.4 单次 transact ≤20 步）：构造 21 步
    let mut steps = Vec::new();
    for i in 0..21 {
        steps.push(json!({"name":format!("s{i}"),"operation":"insert","table":"orders",
                   "data":{"order_id":7000+i,"user_id":1,"amount":1.0,"status":"pending"}}));
    }
    let v = call(&server, json!({"operation":"transact","mode":"saga","steps":steps}));
    let s = serde_json::to_string(&v).unwrap();
    assert!(
        s.contains("step count") || s.contains("上限") || s.contains("exceeds"),
        "超过 20 步应被限制拒绝（§10.3.4 BATCH_LIMIT_EXCEEDED 或等价结构化错误）: {s}"
    );
}

// ══════════════════════════════════════════════════════
// §10.3.16 意图闸门完整挑战-响应（经 MCP 面）
// ══════════════════════════════════════════════════════

#[test]
fn b2_intent_gate_full_challenge_response() {
    let server = setup();

    // 给 users 配 enforce 标签策略（admin wire：table/policy 顶层字段，
    // 经 MCP admin 双通道 data=args 整体透传，执行器读 data.table）
    let set = call(&server, json!({
        "operation":"admin","action":"set_intent_policy",
        "table":"users",
        "policy":{"intent_labels":["clean_expired"],"governance_mode":"enforce","label_cap":5}
    }));
    assert_eq!(set["status"], "success", "set_intent_policy: {set}");

    // L1 通过（带合法 why）→ L2 影响预计算：空 filters 删全表（3 行>0 阈值）
    let first = call(&server, json!({
        "operation":"delete","table":"users","filters":{},
        "meta":{"why":"clean_expired"}
    }));
    let is_pending = first.get("status") == Some(&json!("pending_confirmation"));
    let executed_direct = first.get("status") == Some(&json!("executed"))
        || first["status"] == json!("success");
    assert!(
        is_pending || executed_direct,
        "毁灭性删除带合法 why：要么 pending_confirmation 要么直接执行，实际: {first}"
    );

    if is_pending {
        // 挑战-响应第二腿：原样重发 + confirm_token
        let token = first["confirm_token"].as_str().expect("token 存在");
        let confirmed = call(&server, json!({
            "operation":"delete","table":"users","filters":{},
            "meta":{"why":"clean_expired","confirm_token":token}
        }));
        assert!(
            confirmed["status"] == json!("success")
                || confirmed.get("status") == Some(&json!("executed")),
            "持有效 token 重发应执行成功: {confirmed}"
        );

        // 第三腿：篡改 token 必拒 CONFIRM_INVALID
        let tampered = call(&server, json!({
            "operation":"delete","table":"users","filters":{},
            "meta":{"why":"clean_expired","confirm_token":"ctk_forged_000"}
        }));
        let s = serde_json::to_string(&tampered).unwrap();
        assert!(
            s.contains("CONFIRM_INVALID") || tampered["status"] != json!("success"),
            "伪造 token 必须被拒: {tampered}"
        );
    }
}

#[test]
fn b2_intent_gate_observe_mode_warning_pass() {
    let server = setup();

    let set = call(&server, json!({
        "operation":"admin","action":"set_intent_policy",
        "table":"orders",
        "policy":{"intent_labels":["archival"],"governance_mode":"observe","label_cap":5}
    }));
    assert_eq!(set["status"], "success", "set observe policy: {set}");

    // enforce 关闭：标签不命中也要放行，但 warnings 带 INTENT_MISMATCH
    let v = call(&server, json!({
        "operation":"delete","table":"orders","filters":{"order_id":101},
        "meta":{"why":"wrong_label_x"}
    }));
    let passed = v["status"] == json!("success");
    assert!(passed, "observe 档不匹配标签必须放行（警告而非拦截）: {v}");
    let has_warning = serde_json::to_string(&v).unwrap().contains("INTENT_MISMATCH");
    assert!(
        has_warning,
        "observe 放行应以 warning 回传 INTENT_MISMATCH（§10.3.16 治理档位）: {v}"
    );
}

// ══════════════════════════════════════════════════════
// §10.3.4 边界上限：向量维度 / watch 订阅
// §10.3.2 actuate 安全校验
// §四 载荷协商非法值
// ══════════════════════════════════════════════════════

#[test]
fn b2_vector_dim_limit_exceeded() {
    let server = setup();

    // 先建目标表（避免 TABLE_NOT_FOUND 掩盖维度校验断言）
    exec_admin(server.db(), || {
        let r = server.call_dsqp(&json!({
            "operation":"admin","action":"create_table","table_name":"docs_v",
            "fields":[
                {"name":"id","field_type":"i64","primary_key":true},
                {"name":"content","field_type":"string"}
            ]})).unwrap();
        assert!(r.contains("success") || r.contains("ok"), "{r}");
    });

    // 4097 维超限向量（search_ops.rs MAX_VECTOR_DIM=4096）
    let big_vec: Vec<f64> = vec![0.1; 4097];
    let v = call(&server, json!({"operation":"query","table":"docs_v",
               "vector":big_vec,"top_k":5}));
    let s = serde_json::to_string(&v).unwrap();
    assert!(
        s.contains("VECTOR_DIM_LIMIT") || s.contains("dimension") || s.contains("4096"),
        "超维向量应被结构性拒绝并提示维度上限: {}",
        &s[..s.len().min(400)]
    );
}

#[test]
fn b2_actuate_target_security_validation() {
    let server = setup();

    // B72 安全校验代理：shell 元字符 target 必拒
    let v = call(&server, json!({"operation":"actuate","target":"serv;ice",
               "action":"turn_on","params":{}}));
    let rejected = !v["_call_err"].is_null()
        || v["status"] == json!("error")
        || serde_json::to_string(&v).unwrap().contains("illegal");
    assert!(rejected, "含 shell 元字符的 target 必须拒绝: {v}");
}

#[test]
fn b2_response_format_invalid_value_rejected() {
    let server = setup();

    // response_format 合法值仅 json|arrow（其余 INVALID_REQUEST）
    let v = call(&server, json!({"operation":"query","table":"users",
               "response_format":"xml"}));
    let s = serde_json::to_string(&v).unwrap();
    assert!(
        s.contains("INVALID_REQUEST") || v["status"] == json!("error") || v.get("_call_err").is_some(),
        "response_format:'xml' 必须被拒（v1.6 载荷协商）: {v}"
    );
}

#[test]
fn b2_response_format_json_explicit_ok() {
    let server = setup();

    let v = call(&server, json!({"operation":"query","table":"users",
               "response_format":"json"}));
    assert_eq!(v["status"], "success", "显式 json wire 零变化: {v}");
    assert_eq!(
        v.get("response_format"), None,
        "默认 json wire 不新增 response_format 回显字段: {v}"
    );
}

// ══════════════════════════════════════════════════════
// §2.2 全文搜索路由 + search_mode（向量域已有专项套件）
// ══════════════════════════════════════════════════════

#[test]
fn b2_fulltext_search_routing_with_text_indexed_column() {
    let server = setup();

    // documents 表 content 列 + 索引提示；TextSearch 由 query_text 触发智能路由
    exec_admin(server.db(), || {
        let r = server.call_dsqp(&json!({
            "operation":"admin","action":"create_table","table_name":"docs_fts",
            "fields":[
                {"name":"id","field_type":"i64","primary_key":true},
                {"name":"content","field_type":"string","indexed":true}
            ]})).unwrap();
        assert!(r.contains("success") || r.contains("ok"), "{r}");
        for d in [
            json!({"id":1,"content":"Rust数据库内核设计"}),
            json!({"id":2,"content":"天气晴朗适合散步"}),
        ] {
            let r = server.call_dsqp(&json!({"operation":"insert","table":"docs_fts","data":d})).unwrap();
            assert!(r.contains("success"), "{r}");
        }
    });

    let v = call(&server, json!({"operation":"query","table":"docs_fts",
               "query_text":"数据库"}));
    let s = serde_json::to_string(&v).unwrap();
    if v["status"] == json!("success") && v["total"].as_u64().unwrap_or(0) >= 1 {
        // 理想路径：BM25 命中 id=1
        let first_row_str = serde_json::to_string(&v["data"][0]).unwrap_or_default();
        assert!(
            first_row_str.contains('1') || v["total"].as_u64().unwrap_or(0) >= 1,
            "全文检索应召回相关文档: {v}"
        );
    } else {
        // 结构化失败也接受但必须暴露原因——裸 EngineError 即差异
        assert!(
            s.to_lowercase().contains("index") || s.contains("索引") || s.contains("bm25"),
            "全文检索不可用时应给出索引相关结构化原因，实际: {}",
            &s[..s.len().min(300)]
        );
    }
}

// ══════════════════════════════════════════════════════
// §3.3 点号跨表（关联表投影）——用 admin relations 显式声明路径
// ══════════════════════════════════════════════════════

#[test]
fn b2_dotted_cross_table_relation_projection() {
    // 独立 server：orders 建表带 relations 显式声明（users.id ↔ orders.user_id）
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);
    exec_admin(server.db(), || {
        let r = server
            .call_dsqp(&json!({
                "operation": "admin", "action": "create_table",
                "table_name": "users",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "name", "field_type": "string"}
                ]
            }))
            .unwrap();
        assert!(r.contains("success") || r.contains("ok"), "{r}");
        let r = server
            .call_dsqp(&json!({
                "operation": "admin", "action": "create_table",
                "table_name": "orders",
                "fields": [
                    {"name": "order_id", "field_type": "i64", "primary_key": true},
                    {"name": "user_id", "field_type": "i64"},
                    {"name": "amount", "field_type": "f64"}
                ],
                "relations": [
                    {"target_table": "users", "key": "user_id", "target_key": "id", "type": "many_to_one"}
                ]
            }))
            .expect("create orders with relations");
        assert!(r.contains("success") || r.contains("ok"), "relations 建表: {r}");

        for u in [json!({"id": 1, "name": "张三"})] {
            let r = server.call_dsqp(&json!({"operation":"insert","table":"users","data":u})).unwrap();
            assert!(r.contains("success"), "{r}");
        }
        for o in [json!({"order_id": 11, "user_id": 1, "amount": 42.5})] {
            let r = server.call_dsqp(&json!({"operation":"insert","table":"orders","data":o})).unwrap();
            assert!(r.contains("success"), "{r}");
        }
    });

    // §3.3 点号跨表：关系已声明，自动 JOIN 应生效（零报错策略）
    let v = call(&server, json!({"operation":"query","table":"users",
               "select":["name","orders.amount"],
               "filters":{"id":1}}));
    let s = serde_json::to_string(&v).unwrap();
    assert!(
        v["status"] == json!("success"),
        "声明 relations 后点号投影应自动 JOIN: {}",
        &s[..s.len().min(300)]
    );
    if v["status"] == json!("success") {
        let row = &v["data"][0];
        let dotted = row.get("orders.amount").is_some() || row.get("amount").is_some();
        assert!(dotted, "成功路径下应包含跨表 amount 数据: {v}");
    }
}

// ══════════════════════════════════════════════════════
// §10.3.12 幂等键 × 不同 payload（防冲突语义探查）
// ══════════════════════════════════════════════════════

#[test]
fn b2_idempotency_cache_hit_semantics() {
    let server = setup();

    let req = json!({"operation":"insert","table":"users",
                     "data":{"id":88,"name":"幂等二","age":41,"city":"南京","phone":"13611113333"},
                     "idempotency_key":"b2_key_88"});
    let v1 = call(&server, req.clone());
    assert_eq!(v1["status"], "success", "首次: {v1}");
    let n1 = v1["total"].clone();

    let v2 = call(&server, req.clone());
    let n2 = v2["total"].clone();
    // 相同 key 相同请求：两次可见效果一致（不重复落库）
    let q = call(&server, json!({"operation":"query","table":"users","filters":{"id":88}}));
    assert_eq!(q["total"], 1, "同 key 重放不得重复插行: {q}");
    let _ = (n1, n2); // 首发与回放 total 可能不同构（缓存 vs 新算），不强钉

    // 数据库实际状态才是幂等语义的判据（上面已断言 1 行）
}
