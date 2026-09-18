//! DSQP 输入面 Proptest（pks-mcp，plan41.1 P2，2026-09-18）。
//!
//! 被测：`McpServer::call_dsqp` 统一入口（JSON-RPC 之上的 DSQP 操作面）。
//!
//! 不变式（对应 server/tools.rs 输入验证契约，源码核对于 2026-09-18）：
//! 1. 无 panic：任意 JSON 载荷 → Ok|Err，绝无 unwind；
//! 2. operation 缺失/非字符串 → Err 且报 "missing 'operation' field"；
//! 3. insert 缺 data（含 null）→ Err "Missing required 'data' field for insert"；
//! 4. update 缺 data / 缺 filters → 分别报对应 "Missing required" 错；
//! 5. delete 缺 filters → Err "Missing required 'filters' field for delete"。
//!
//! 布隆式旁注：这些门是安全关键（防全表 update/delete），属性化随机输入
//! 比枚举用例更难被后续重构悄悄削弱。

use proptest::prelude::*;
use serde_json::{Value, json};

// ---- 任意 JSON 策略（限深防组合爆炸） ----

fn arb_scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| Value::Number(n.into())),
        (any::<f64>()
            .prop_filter("finite", |f| f.is_finite()))
            .prop_map(|f| Value::Number(
                serde_json::Number::from_f64(f).unwrap_or_else(|| 0i64.into())
            )),
        any::<String>().prop_map(Value::String),
    ]
}

fn arb_json(depth: u32) -> impl Strategy<Value = Value> {
    if depth == 0 {
        return arb_scalar().boxed();
    }
    prop_oneof![
        arb_scalar(),
        prop::collection::vec(arb_json(depth - 1), 0..4).prop_map(Value::Array),
        prop::collection::hash_map("[a-zA-Z_]{0,8}", arb_json(depth - 1), 0..4)
            .prop_map(|m| Value::Object(m.into_iter().collect())),
    ]
    .boxed()
}

fn make_server() -> pks_mcp::server::McpServer {
    let db = pks_mcp::engine::PksDb::open_memory().expect("open_memory 失败");
    pks_mcp::server::McpServer::new(db)
}

proptest! {
    // 32 cases：McpServer::open_memory 每例全栈启动（数百 ms），64 例在夜巡
    // 高负载下实测拖到 40min+（R16 首跑台账）；32 例保探測多样性且夜巡友好。
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// 不变式 1：任意 JSON → 永不 panic
    #[test]
    fn arbitrary_payload_never_panics(payload in arb_json(3)) {
        let srv = make_server();
        let _ = srv.call_dsqp(&payload);
    }

    /// 不变式 1b：已知操作 × 任意数据体 → 永不 panic
    #[test]
    fn known_ops_with_arbitrary_body_never_panics(
        op in "[a-z]{1,12}",
        body in arb_json(2),
    ) {
        let srv = make_server();
        let mut args = json!({"operation": op});
        if let Value::Object(m) = body {
            for (k, v) in m {
                args[k.as_str()] = v;
            }
        }
        let _ = srv.call_dsqp(&args);
    }

    /// 不变式 2：operation 缺失或非字符串 → 明确 Err
    #[test]
    fn missing_or_non_string_operation_is_err(field in arb_scalar()) {
        let srv = make_server();
        // 字段缺失
        if let Err(e) = srv.call_dsqp(&json!({"table": "t"})) {
            prop_assert!(e.contains("missing 'operation' field"));
        } else {
            panic!("缺 operation 必须 Err");
        }
        // 字段存在但非字符串
        if field.is_string() {
            return Ok(()); // 字符串情形归不变式 1
        }
        let r = srv.call_dsqp(&json!({ "operation": field }));
        prop_assert!(r.is_err(), "非字符串 operation 必须 Err");
    }

    /// 不变式 3：insert 缺 data/null data → Err（安全门）。
    /// 注意：data 齐全时走懒建表路径可能 Ok（产品语义），不在此断言方向。
    #[test]
    fn insert_without_data_is_err(data in prop::option::of(arb_json(0))) {
        let srv = make_server();
        let mut args = json!({"operation": "insert", "table": "no_such_t"});
        if let Some(d) = data {
            args["data"] = d;
        }
        if args.get("data").map(|d| d.is_null()).unwrap_or(true) {
            match srv.call_dsqp(&args) {
                Ok(_) => panic!("data 缺失/null 的 insert 不应 Ok"),
                Err(e) => prop_assert!(e.contains("Missing required 'data' field for insert")),
            }
        } else {
            let _ = srv.call_dsqp(&args); // 无 panic 即可（方向不限）
        }
    }

    /// 不变式 4：update 缺 data / 缺 filters → 对应 Err（安全门）。
    /// 两字段齐全时表不存在可能 Ok(0 行) 或 Err（懒语义），不断言方向。
    #[test]
    fn update_requires_data_and_filters(
        has_data in any::<bool>(),
        has_filters in any::<bool>(),
    ) {
        let srv = make_server();
        let mut args = json!({"operation": "update", "table": "no_such_t"});
        if has_data {
            args["data"] = json!({"a": 1});
        }
        if has_filters {
            args["filters"] = json!({"id": 1});
        }
        let result = srv.call_dsqp(&args);
        if !has_data {
            prop_assert!(matches!(&result, Err(e) if e.contains("'data' field for update")),
                "缺 data 必须报错: {result:?}");
        } else if !has_filters {
            prop_assert!(matches!(&result, Err(e) if e.contains("'filters' field for update")),
                "缺 filters 必须报错: {result:?}");
        }
    }

    /// 不变式 5：delete 缺 filters → Err
    #[test]
    fn delete_without_filters_is_err(filters in prop::option::of(arb_json(0))) {
        let srv = make_server();
        let mut args = json!({"operation": "delete", "table": "no_such_t"});
        if let Some(f) = filters {
            args["filters"] = f;
        } else {
            match srv.call_dsqp(&args) {
                Err(e) => prop_assert!(e.contains("Missing required 'filters' field for delete")),
                Ok(_) => panic!("无 filters 的 delete 不应 Ok"),
            }
        }
    }
}
