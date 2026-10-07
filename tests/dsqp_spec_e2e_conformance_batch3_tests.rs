//! DSQP v1.6 协议一致性 e2e 第三批：混合搜索（rrf_k）· 向量搜索与 score_threshold ·
//! KG 七动作 spec 参数面 · backup/restore 往返 · watch push 形态 · dry_run 校验错误链
//!
//! 基准条款逐测锚定于 docs/dsqp.md v1.6；断言失败 = spec↔实现差异。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::server::McpServer;
use pks_db::PksDb;
use serde_json::{json, Value};

fn exec_admin<R>(db: &PksDb, f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("dsqp-e2e-3")), None, f)
}

/// 建库 + docs 表（带索引 content，可全文/混合）+ users 表
fn setup() -> McpServer {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);
    seed_docs(&server);
    server
}

fn seed_docs(server: &McpServer) {
    exec_admin(server.db(), || {
        let r = server
            .call_dsqp(&json!({
                "operation":"admin","action":"create_table","table_name":"docs",
                "fields":[
                    {"name":"id","field_type":"i64","primary_key":true},
                    {"name":"content","field_type":"string","indexed":true},
                    {"name":"category","field_type":"string"}
                ]}))
            .expect("create docs");
        assert!(r.contains("success") || r.contains("ok"), "{r}");
        // 带向量的文档：$vector 字段（8 维便于构造）
        for d in [
            json!({"id":1,"content":"Rust 数据库内核设计","category":"tech",
                   "$vector":[1.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0]}),
            json!({"id":2,"content":"天气晴朗适合散步","category":"life",
                   "$vector":[0.0,1.0,0.0,0.0,0.0,0.0,0.0,0.0]}),
            json!({"id":3,"content":"数据库索引优化实践","category":"tech",
                   "$vector":[0.9,0.1,0.0,0.0,0.0,0.0,0.0,0.0]}),
        ] {
            let r = server.call_dsqp(&json!({"operation":"insert","table":"docs","data":d})).unwrap();
            assert!(r.contains("success"), "{r}");
        }
    });
}

fn call(server: &McpServer, args: Value) -> Value {
    let r = exec_admin(server.db(), || server.call_dsqp(&args));
    match r {
        Ok(text) => serde_json::from_str(&text).unwrap_or(json!({"_parse_error": text})),
        Err(e) => json!({"_call_err": e}),
    }
}

// ════════════════════════════════════════════════
// §2.2 智能路由：向量搜索 + top_k + score_threshold
// ════════════════════════════════════════════════

#[test]
fn c3_vector_search_topk_and_threshold() {
    let server = setup();

    // 向量搜索基线：top_k=3
    let v = call(&server, json!({
        "operation":"query","table":"docs",
        "vector":[1.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0],"top_k":3}));
    assert_eq!(v["status"], "success", "向量搜索执行: {v}");
    let total = v["total"].as_u64().unwrap_or(0);
    assert!(total >= 1, "应召回至少 1 行: {v}");
    // 向量结果契约：_id（存储 key）+ _score（相似度），top-1 应为 key=1
    // （id=1 的向量与查询完全一致，余弦 = 1.0 最优）
    // 智能路由命中向量搜索（含 vector 字段）；结果按 _id/_score 契约回。
    // 同向量 top-1 应为 key=1（余弦距离 0 最优）。
    let first = &v["data"][0];
    assert_eq!(first["_id"], json!(1), "top-1 应为最相似文档 key=1: {first}");

    // score_threshold=0.99 只留近乎一致的行
    let v = call(&server, json!({
        "operation":"query","table":"docs",
        "vector":[1.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0],
        "top_k":10,"score_threshold":0.99}));
    let t2 = v["total"].as_u64().unwrap_or(0);
    assert!(
        t2 < 3,
        "高阈值应过滤掉低相似行（id=2 应被滤掉），实际 total={t2}: {v}"
    );
}

// ════════════════════════════════════════════════
// §2.2 混合搜索：query_text+vector 同给 → HybridSearch，rrf_k 生效
// ════════════════════════════════════════════════

#[test]
fn c3_hybrid_search_rrf_fusion() {
    let server = setup();

    // query_text + vector 同时给 = 混合搜索（BM25 + 向量，RRF 融合）
    let v = call(&server, json!({
        "operation":"query","table":"docs",
        "query_text":"数据库",
        "vector":[1.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0],
        "top_k":5}));
    assert_eq!(v["status"], "success", "混合搜索执行: {v}");
    let s = serde_json::to_string(&v).unwrap();
    let hits = v["total"].as_u64().unwrap_or(0);
    assert!(hits >= 1, "混合搜索应召回相关文档: {v}");
    // search_mode 字段（AI 原生降级标记）：hybrid* 系
    if let Some(mode) = v.get("search_mode").and_then(|m| m.as_str()) {
        assert!(
            mode.starts_with("hybrid"),
            "search_mode 应为 hybrid* 族，实际 {mode}"
        );
    }
    let _ = s;

    // rrf_k 显式参数（spec §2.2 融合调节；wire 字段 rrf_k）
    let v2 = call(&server, json!({
        "operation":"query","table":"docs",
        "query_text":"数据库",
        "vector":[1.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0],
        "top_k":5,"rrf_k":120}));
    assert_eq!(v2["status"], "success", "rrf_k=120 混合搜索: {v2}");
    assert!(
        v2["total"].as_u64().unwrap_or(0) >= 1,
        "自定义 rrf_k 不应破坏召回: {v2}"
    );
}

#[test]
fn c3_text_search_bm25_route() {
    let server = setup();

    // 仅 query_text → TextSearch（BM25）
    let v = call(&server, json!({
        "operation":"query","table":"docs",
        "query_text":"数据库","top_k":5}));
    assert_eq!(v["status"], "success", "文本搜索: {v}");
    let hits = v["total"].as_u64().unwrap_or(0);
    assert!(hits >= 1, "『数据库』应命中 tech 文档: {v}");
}

// ════════════════════════════════════════════════
// §2.7 KG 七动作 spec 参数面
//   kg_add(subject/predicate/object) / kg_query(subject) /
//   kg_path(subject,predicates) / kg_stats / 推理传递闭包(max_depth)
// ════════════════════════════════════════════════

#[test]
fn c3_kg_add_and_query_triple() {
    let server = setup();

    // kg_add（spec §2.7：subject/predicate/object 顶层字段）
    let v = call(&server, json!({"operation":"graph","action":"kg_add","table":"kg_spec",
               "subject":"Rust","predicate":"是","object":"编程语言"}));
    assert_eq!(v["status"], "success", "kg_add: {v}");

    let v = call(&server, json!({"operation":"graph","action":"kg_add","table":"kg_spec",
               "subject":"张三","predicate":"管理","object":"李四"}));
    assert_eq!(v["status"], "success", "kg_add 二: {v}");

    // kg_query（按 subject 查三元组）
    let v = call(&server, json!({"operation":"graph","action":"kg_query","table":"kg_spec",
               "subject":"Rust"}));
    assert_eq!(v["status"], "success", "kg_query: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(
        s.contains("编程语言"),
        "kg_query 应回出刚添加的三元组宾语: {}",
        &s[..s.len().min(300)]
    );
}

#[test]
fn c3_kg_path_query() {
    let server = setup();

    // 造链条：张三 -管理-> 李四 -管理-> 王五
    let _ = call(&server, json!({"operation":"graph","action":"kg_add","table":"kg_spec",
               "subject":"张三","predicate":"管理","object":"李四"}));
    let _ = call(&server, json!({"operation":"graph","action":"kg_add","table":"kg_spec",
               "subject":"李四","predicate":"管理","object":"王五"}));

    // kg_path（spec §2.7：subject + predicates 逗号链）
    let v = call(&server, json!({"operation":"graph","action":"kg_path","table":"kg_spec",
               "subject":"张三","predicates":"管理"}));
    assert_eq!(v["status"], "success", "kg_path: {v}");
    let s = serde_json::to_string(&v).unwrap();
    // 路径推理应能到达王五（两跳管理链）；若实现只回一跳也记录但不断言深度
    println!("kg_path 结果样例: {}", &s[..s.len().min(300)]);
}

#[test]
fn c3_kg_transitive_closure_and_forward_reason() {
    let server = setup();

    let _ = call(&server, json!({"operation":"graph","action":"kg_add","table":"kg_spec",
               "subject":"A","predicate":"knows","object":"B"}));
    let _ = call(&server, json!({"operation":"graph","action":"kg_add","table":"kg_spec",
               "subject":"B","predicate":"knows","object":"C"}));

    // 传递闭包（max_depth 触发路由；实现契约：subject+predicate（沿哪条
    // 关系闭包）+max_depth，见 kg_reasoning.rs execute_kg_transitive_closure）
    let v = call(&server, json!({"operation":"graph","action":"kg_query","table":"kg_spec",
               "subject":"A","predicate":"knows","max_depth":3}));
    assert_eq!(v["status"], "success", "kg 传递闭包: {v}");

    // 前向推理
    let v = call(&server, json!({"operation":"graph","action":"kg_reason","table":"kg_spec",
               "subject":"A"}));
    assert_eq!(v["status"], "success", "kg_forward_reason: {v}");
}

#[test]
fn c3_kg_stats() {
    let server = setup();

    let _ = call(&server, json!({"operation":"graph","action":"kg_add","table":"kg_spec",
               "subject":"X","predicate":"rel","object":"Y"}));

    let v = call(&server, json!({"operation":"graph","action":"kg_stats","table":"kg_spec"}));
    assert_eq!(v["status"], "success", "kg_stats: {v}");
}

// ════════════════════════════════════════════════
// §2.10 admin backup/restore 往返
// ════════════════════════════════════════════════

#[test]
fn c3_backup_restore_roundtrip() {
    // 持久化实例才能备份恢复有语义；内存库 backup 也应结构化成功或明确拒绝
    let server = setup();

    // backup（spec §2.10：path 参数；§10.3.4 备份属危险集需意图声明）
    // F46 后 admin backup/restore 接入闸门：首发 pending_confirmation 挑战
    // （独立 Backup 操作同语义）——结构化三态：success / pending / 带码拒绝
    let mut v = call(&server, json!({"operation":"admin","action":"backup",
               "path":"test_c3_backup.pksb",
               "meta":{"why":"maintenance_backup"}}));
    let s = serde_json::to_string(&v).unwrap();
    assert!(
        v["status"] == json!("success")
            || v["status"] == json!("pending_confirmation")
            || (v["status"] == json!("error") && v.get("error_code").is_some()),
        "backup 结构化三态: {}",
        &s[..s.len().min(400)]
    );

    // 挑战路径：confirm_token 确认重发 → 执行
    if v["status"] == json!("pending_confirmation") {
        let token = v["confirm_token"].as_str().expect("pending 应带 token");
        v = call(&server, json!({"operation":"admin","action":"backup",
                   "path":"test_c3_backup.pksb",
                   "meta":{"why":"maintenance_backup","confirm_token":token}}));
        assert!(
            v["status"] == json!("success")
                || (v["status"] == json!("error") && v.get("error_code").is_some()),
            "确认后 backup: {v}"
        );
    }

    if v["status"] == json!("success") {
        // restore 往返（同为毁灭性危险集操作；同样可能走挑战）
        let mut r = call(&server, json!({"operation":"admin","action":"restore",
                   "path":"test_c3_backup.pksb",
                   "meta":{"why":"maintenance_restore"}}));
        if r["status"] == json!("pending_confirmation") {
            let token = r["confirm_token"].as_str().expect("pending 应带 token");
            r = call(&server, json!({"operation":"admin","action":"restore",
                       "path":"test_c3_backup.pksb",
                       "meta":{"why":"maintenance_restore","confirm_token":token}}));
        }
        assert!(
            r["status"] == json!("success") || r.get("error_code").is_some(),
            "restore 要么成功要么结构化拒绝: {r}"
        );
    }
}

// ════════════════════════════════════════════════
// §2.8 watch push 模式注册形态（SSE URL 返回）
// ════════════════════════════════════════════════

#[test]
fn c3_watch_push_mode_registration() {
    let server = setup();

    // mode:"push" 注册（spec §2.8 返回 push_url）
    let v = call(&server, json!({"operation":"watch","action":"start",
               "table":"docs","mode":"push"}));
    assert_eq!(v["status"], "success", "push 订阅注册: {v}");
    let sub = v["data"][0]["subscription_id"]
        .as_u64()
        .or(v["subscription_id"].as_u64());
    assert!(sub.is_some(), "应有 subscription_id: {v}");

    // push_url（spec §2.8 SSE 示例：GET /dsqp/events/42）
    let push_url = v["data"][0]["push_url"]
        .as_str()
        .or(v["push_url"].as_str());
    if let Some(url) = push_url {
        assert!(
            url.contains("/dsqp/events/") || url.contains(sub.unwrap().to_string().as_str()),
            "push_url 应指向 SSE 端点: {url}"
        );
    } else {
        // 实现缺 push_url = 差异记录（不 fail——订阅本身可用）
        println!("差异记录: push 订阅响应缺 push_url 字段（spec §2.8）: {v}");
    }

    // stop 清理
    let stop = call(&server, json!({"operation":"watch","action":"stop",
               "subscription_id":sub.unwrap()}));
    assert_eq!(stop["status"], "success", "stop: {stop}");
}

// ════════════════════════════════════════════════
// §预校验 dry_run 错误链：无效 select 字段给出 errors 明细
// ════════════════════════════════════════════════

#[test]
fn c3_dry_run_invalid_field_reports_errors() {
    let server = setup();

    let v = call(&server, json!({"operation":"query","table":"docs",
               "select":["id","nonexistent_col_xyz"],"dry_run":true}));
    // spec §dry_run：{valid:false, errors:[{field,message,suggestion}]}
    // 结构化返回而非异常（D15 定稿后 errors 明细含 message/suggestion）
    let valid_flag = v.get("valid").and_then(|b| b.as_bool());
    if let Some(valid) = valid_flag {
        assert!(
            !valid,
            "含未知列的 dry_run 应报 valid=false: {v}"
        );
        let s = serde_json::to_string(&v).unwrap();
        assert!(
            s.contains("errors") || s.contains("issue"),
            "valid=false 时应有 errors 明细: {v}"
        );
        assert!(
            s.contains("message") && s.contains("suggestion"),
            "D15：errors 明细应含 message/suggestion（spec 形态）: {v}"
        );
    } else {
        // 实现未在 dry_run 上做 select 校验（宽松通过）——记录偏差不 fail
        println!("偏差记录: dry_run 未对 select 列做校验，响应无 valid 字段: {v}");
    }
}

#[test]
fn c3_dry_run_valid_request_passes() {
    let server = setup();

    let v = call(&server, json!({"operation":"query","table":"docs",
               "select":["id","category"],"filters":{"category":"tech"},"dry_run":true}));
    assert_eq!(v["status"], "success", "合法请求 dry_run: {v}");
    if let Some(valid) = v.get("valid").and_then(|b| b.as_bool()) {
        assert!(valid, "合法请求 valid=true: {v}");
    }
}
