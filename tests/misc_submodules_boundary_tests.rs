//! 低优先级子模块边界值与异常值深度加固测试。
//!
//! 覆盖 cache / entity / ffi / metrics / mcp / approximate_query 等阶段 2 步骤 B+G 盲区。

use dashmap::DashMap;
use pks_db::cache::filter_plan::FilterPlan;
use pks_db::cache::fingerprint::{fingerprint, pattern_fingerprint};
use pks_db::cache::CacheManager;
use pks_db::storage::ttl::TtlManager;
use pretty_assertions::assert_eq;
use proptest::prelude::*;
// F6: filter_plan 全局 free fn 已移除（实例化到 CacheManager）。用测试专用共享 CM + 本地包装。
static MISC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn prepare_filter(filters: &std::collections::HashMap<String, serde_json::Value>) -> String {
    MISC_CM.prepare_filter(filters).to_string()
}
fn get_filter_plan(filter_id: &str) -> Option<FilterPlan> {
    MISC_CM.get_filter_plan(filter_id)
}
fn clear_filter_plan_cache() {
    MISC_CM.clear_filter_plans();
}
use pks_db::entity::{
    deserialize_entity, find_join_path, get_entity, register_entity, remove_entity,
    serialize_entity, AccessLevel, EntityDef, FieldDef, FieldType, NamespaceMode, RelationDef,
    RelationGraph,
};
use pks_db::ffi;
use pks_db::mcp::server::jsonrpc;
use pks_db::mcp::server::tools_route::{route_operation, route_transact};
use pks_db::mcp::server::tools_translate::{parse_select, translate_filter_value};
use pks_db::mcp::McpServer;
use pks_db::metrics::{MetricsSnapshot, PksMetrics};
use pks_db::protocol::{AggregateFunction, DsqpOperation};
use pks_db::storage::approx_query_cache::{query_fingerprint, ApproxQueryCache};
use pks_db::storage::approximate_query::{
    calculate_sample_size, reservoir_sample_with_seed, sample_with_strategy,
    stratified_sample_with_seed, uniform_sample_with_seed, SamplingStrategy,
};
use pks_db::storage::observer::ObserverSystem;
use rstest::rstest;
use serde_json::{json, Value};
use serial_test::serial;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static UNIQUE_ID: AtomicU64 = AtomicU64::new(0);

fn unique(prefix: &str) -> String {
    let n = UNIQUE_ID.fetch_add(1, Ordering::SeqCst);
    format!("misc_{prefix}_{}_{n}", std::process::id())
}

fn filters(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn sample_values(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| json!({"id": i, "group": i % 3, "value": i as f64}))
        .collect()
}

fn row(id: i64) -> HashMap<String, Value> {
    filters(&[("id", json!(id)), ("name", json!(format!("n{id}")))])
}

fn rows(count: usize) -> Vec<HashMap<String, Value>> {
    (0..count).map(|i| row(i as i64)).collect()
}

fn field(name: &str, primary_key: bool) -> FieldDef {
    FieldDef {
        name: name.to_string(),
        field_type: FieldType::String,
        primary_key,
        nullable: !primary_key,
        ..Default::default()
    }
}

fn entity_with_fields(table_name: &str, fields: Vec<FieldDef>) -> EntityDef {
    EntityDef {
        table_name: table_name.to_string(),
        fields,
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    }
}

fn test_temp_root() -> PathBuf {
    if cfg!(windows) {
        let path = PathBuf::from(r"D:\pks-tmp");
        std::fs::create_dir_all(&path).expect("创建 D:\\pks-tmp 临时目录失败");
        path
    } else {
        std::env::temp_dir()
    }
}

fn open_memory_handle() -> ffi::PksDbHandle {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0, "内存模式 FFI 句柄不应为 null");
    handle
}

/// 空 operation/table/filters/fields 仍应生成标准 SHA-256 hex 指纹。
#[test]
fn fingerprint_returns_sha256_hex_for_all_empty_inputs() {
    // Arrange
    let filters = HashMap::new();
    let fields = HashMap::new();

    // Act
    let fp = fingerprint("", "", &filters, &fields);

    // Assert
    assert_eq!(fp.len(), 64, "SHA-256 hex 指纹长度应为 64");
    assert!(
        fp.chars().all(|c| c.is_ascii_hexdigit()),
        "指纹只能包含十六进制字符，实际为 {fp}"
    );
}

/// 长度前缀哈希应区分简单拼接会碰撞的 operation/table 组合。
#[test]
fn fingerprint_length_prefix_distinguishes_ambiguous_operation_table_pairs() {
    // Arrange
    let filters = HashMap::new();
    let fields = HashMap::new();

    // Act
    let left = fingerprint("selec", "tusers", &filters, &fields);
    let right = fingerprint("select", "users", &filters, &fields);

    // Assert
    assert_ne!(left, right, "长度前缀应避免 operation/table 拼接歧义");
}

/// fields 中字段顺序不同但集合相同，应产生相同精确指纹。
#[test]
fn fingerprint_canonicalizes_field_order_within_each_table() {
    // Arrange
    let filters = HashMap::new();
    let mut fields_a = HashMap::new();
    fields_a.insert(
        "users".to_string(),
        vec!["name".to_string(), "id".to_string()],
    );
    let mut fields_b = HashMap::new();
    fields_b.insert(
        "users".to_string(),
        vec!["id".to_string(), "name".to_string()],
    );

    // Act
    let fp_a = fingerprint("select", "users", &filters, &fields_a);
    let fp_b = fingerprint("select", "users", &filters, &fields_b);

    // Assert
    assert_eq!(fp_a, fp_b, "字段列表应排序后再参与指纹计算");
}

/// pattern_fingerprint 应把数组长度纳入模式，避免不同 arity 的 $in 结构混淆。
#[test]
fn pattern_fingerprint_distinguishes_array_lengths() {
    // Arrange
    let one = filters(&[("tag", json!(["a"]))]);
    let two = filters(&[("tag", json!(["a", "b"]))]);

    // Act
    let fp_one = pattern_fingerprint("select", "docs", &one, &HashMap::new());
    let fp_two = pattern_fingerprint("select", "docs", &two, &HashMap::new());

    // Assert
    assert_ne!(fp_one, fp_two, "数组长度不同应得到不同模式指纹");
}

/// 空过滤条件 prepare_filter 应缓存空计划，且清理后不可命中旧 filter_id。
#[test]
fn filter_plan_empty_filters_cache_and_clear_are_idempotent() {
    // Arrange
    let filters = HashMap::new();

    // Act
    let filter_id = prepare_filter(&filters);
    let plan = get_filter_plan(&filter_id).expect("空过滤条件也应产生可缓存计划");
    clear_filter_plan_cache();
    clear_filter_plan_cache();

    // Assert
    assert_eq!(filter_id, "filter:", "空过滤条件指纹应为稳定边界值");
    assert_eq!(plan.filters.len(), 0, "空过滤条件应编译为空计划");
    assert!(
        get_filter_plan(&filter_id).is_none(),
        "clear_filter_plan_cache 后旧计划不应再命中"
    );
}

/// TTL=0 应按约定忽略注册，空表名也不应留下 TTL 条目。
#[test]
fn ttl_bridge_zero_ttl_does_not_register_even_for_empty_table() {
    // Arrange（ttl_bridge 中间层已删，直接测 TtlManager 实例）
    let ttl = TtlManager::new();
    let table = "";
    let key = i64::MIN;

    // Act
    ttl.register(table, key, 0);

    // Assert
    assert!(!ttl.has_ttl(table, key), "TTL=0 不应注册条目");
    assert!(
        !ttl.is_expired(table, key),
        "未注册 TTL 的 key 不应被视为过期"
    );
}

/// TTL=u64::MAX 不应因 Instant 溢出 panic，并应被视为未过期的有效 TTL。
#[test]
fn ttl_bridge_max_ttl_registers_without_immediate_expiry() {
    // Arrange（ttl_bridge 中间层已删，直接测 TtlManager 实例）
    let ttl = TtlManager::new();
    let table = unique("ttl_max");
    let key = i64::MAX;

    // Act
    ttl.register(&table, key, u64::MAX);

    // Assert
    assert!(ttl.has_ttl(&table, key), "u64::MAX TTL 应成功注册");
    assert!(!ttl.is_expired(&table, key), "超大 TTL 不应立即过期");
}

/// 重复字段名时 find_field 按当前契约返回第一个匹配字段，避免后续字段静默覆盖查询语义。
#[test]
fn entity_def_find_field_returns_first_when_duplicate_field_names() {
    // Arrange
    let def = entity_with_fields(
        "dup_fields",
        vec![
            FieldDef {
                field_type: FieldType::I64,
                ..field("dup", false)
            },
            FieldDef {
                field_type: FieldType::Bytes,
                ..field("dup", true)
            },
        ],
    );

    // Act
    let found = def.find_field("dup").expect("重复字段名至少应命中首个字段");

    // Assert
    assert_eq!(found.field_type, FieldType::I64, "应返回第一个重复字段");
    assert!(
        !found.primary_key,
        "第一个重复字段的 primary_key 标记应保留"
    );
}

/// 同一字段同时标记 hidden 与 sensitive 时，应同时出现在两个安全字段集合中。
#[test]
fn entity_def_hidden_sensitive_sets_include_overlapping_field() {
    // Arrange
    let mut secret = field("token", false);
    secret.hidden = true;
    secret.sensitive = true;
    let def = entity_with_fields("secure", vec![field("id", true), secret]);

    // Act
    let hidden = def.hidden_field_names();
    let sensitive = def.sensitive_field_names();

    // Assert
    assert!(hidden.contains("token"), "hidden 集合应包含 token");
    assert!(sensitive.contains("token"), "sensitive 集合应包含 token");
    assert_eq!(hidden.len(), 1, "hidden 集合不应误含普通字段");
    assert_eq!(sensitive.len(), 1, "sensitive 集合不应误含普通字段");
}

/// validate_fields 对重复请求的已知字段应保持幂等成功，不因重复字段误报。
#[test]
fn entity_def_validate_fields_accepts_duplicate_existing_names() {
    // Arrange
    let def = entity_with_fields("users", vec![field("id", true), field("name", false)]);
    let requested = vec!["name".to_string(), "name".to_string(), "id".to_string()];

    // Act
    let result = def.validate_fields(&requested);

    // Assert
    match result {
        Ok(()) => {}
        Err(other) => panic!("重复的已知字段名应校验通过，实际错误为 {other:?}"),
    }
}

/// validate_fields 对空字符串字段名应返回 FieldNotFound，并保留原始空字段名。
#[test]
fn entity_def_validate_fields_reports_empty_missing_name_exactly() {
    // Arrange
    let def = entity_with_fields("users", vec![field("id", true)]);

    // Act
    let result = def.validate_fields(&[String::new()]);

    // Assert
    match result {
        Err(pks_db::PksError::FieldNotFound(name)) => {
            assert_eq!(name, "", "错误中应保留空字符串字段名")
        }
        Ok(()) => panic!("空字符串字段名不存在，应返回 FieldNotFound"),
        Err(other) => panic!("期望 FieldNotFound，实际为 {other:?}"),
    }
}

/// schema 反序列化空字节应返回 Internal 错误，并包含 schema 根因上下文。
#[test]
fn entity_schema_deserialize_empty_bytes_reports_schema_context() {
    // Arrange
    let bytes: &[u8] = &[];

    // Act
    let result = deserialize_entity(bytes);

    // Assert
    match result {
        Err(pks_db::PksError::Internal(message)) => {
            assert!(
                message.contains("schema"),
                "错误应说明 schema 上下文: {message}"
            );
            assert!(
                message.contains("反序列化"),
                "错误应说明反序列化失败: {message}"
            );
        }
        Ok(entity) => panic!("空字节不应反序列化成功: {entity:?}"),
        Err(other) => panic!("期望 Internal 错误，实际为 {other:?}"),
    }
}

/// schema 反序列化损坏字节应返回带 schema 上下文的错误而不是裸 codec 错误。
#[rstest]
#[case::single_zero(vec![0x00])]
#[case::random_prefix(vec![0xff, 0x7f, 0x13, 0x37])]
#[case::truncated_entity_name(vec![0x05, b'u', b's'])]
fn entity_schema_deserialize_corrupt_bytes_reports_internal_error(#[case] bytes: Vec<u8>) {
    // Arrange
    let corrupt = bytes;

    // Act
    let result = deserialize_entity(&corrupt);

    // Assert
    match result {
        Err(pks_db::PksError::Internal(message)) => {
            assert!(
                message.contains("schema 反序列化失败"),
                "错误上下文不完整: {message}"
            );
        }
        Ok(entity) => panic!("损坏字节不应反序列化成功: {entity:?}"),
        Err(other) => panic!("期望 Internal 错误，实际为 {other:?}"),
    }
}

/// FieldType / AccessLevel / NamespaceMode 对非法标签应明确拒绝。
#[rstest]
#[case::field_type_uppercase(r#""I64""#, "FieldType")]
#[case::access_uppercase(r#""AUTO""#, "AccessLevel")]
#[case::namespace_unknown(r#""archive""#, "NamespaceMode")]
fn entity_serde_rejects_invalid_enum_labels(#[case] raw: &str, #[case] target: &str) {
    // Arrange + Act
    let message = match target {
        "FieldType" => serde_json::from_str::<FieldType>(raw)
            .expect_err("非法 FieldType 标签应被拒绝")
            .to_string(),
        "AccessLevel" => serde_json::from_str::<AccessLevel>(raw)
            .expect_err("非法 AccessLevel 标签应被拒绝")
            .to_string(),
        "NamespaceMode" => serde_json::from_str::<NamespaceMode>(raw)
            .expect_err("非法 NamespaceMode 标签应被拒绝")
            .to_string(),
        other => panic!("未知枚举目标: {other}"),
    };

    // Assert
    assert!(
        message.contains("unknown variant") || message.contains("expected"),
        "非法枚举标签应给出 serde 变体错误，实际: {message}"
    );
}

/// 空表名实体可注册、查询并删除，registry 不应因空 key panic。
#[test]
fn entity_registry_empty_table_name_register_get_and_remove_is_stable() {
    // Arrange
    let entity_graph: DashMap<String, EntityDef> = DashMap::new();
    let relation_graph = RelationGraph::new();
    let def = entity_with_fields("", vec![field("id", true)]);

    // Act
    register_entity(&entity_graph, &relation_graph, def);
    let found_table = get_entity(&entity_graph, "").map(|r| r.table_name.clone());
    remove_entity(&entity_graph, &relation_graph, "");
    let after_remove = get_entity(&entity_graph, "").is_some();

    // Assert
    assert_eq!(found_table.as_deref(), Some(""), "空表名 key 应可精确查询");
    assert!(!after_remove, "remove_entity 后空表名实体应被移除");
}

/// via key 消歧时，RelationGraph 应优先返回 source_key 匹配的出边。
#[test]
fn entity_graph_find_join_path_prefers_matching_via_key() {
    // Arrange
    let relation_graph = RelationGraph::new();
    let mut relations = HashMap::new();
    relations.insert(
        "bad".to_string(),
        RelationDef {
            target_table: "target".to_string(),
            key: "wrong_id".to_string(),
            target_key: "src_id".to_string(),
            access: AccessLevel::Auto,
        },
    );
    relations.insert(
        "good".to_string(),
        RelationDef {
            target_table: "target".to_string(),
            key: "tenant_id".to_string(),
            target_key: "tenant_id".to_string(),
            access: AccessLevel::Explicit,
        },
    );
    relation_graph.load_entity(&EntityDef {
        table_name: "source".to_string(),
        fields: vec![],
        relations,
        mode: NamespaceMode::Region,
    });
    let via = HashMap::from([("source".to_string(), "tenant_id".to_string())]);

    // Act
    let path = find_join_path(&relation_graph, "source", "target", Some(&via))
        .expect("source -> target 应可达");

    // Assert
    assert_eq!(path.len(), 1, "直接边应返回单跳路径");
    assert_eq!(
        path[0].source_key, "tenant_id",
        "via key 应优先匹配 tenant_id"
    );
    assert_eq!(path[0].target_key, "tenant_id", "target_key 应来自匹配边");
}

/// schema 二进制序列化应保留无主键实体的结构，不偷偷补主键。
#[test]
fn entity_schema_roundtrip_preserves_missing_primary_key() {
    // Arrange
    let original = entity_with_fields("no_pk", vec![field("name", false)]);

    // Act
    let bytes = serialize_entity(&original).expect("无主键实体序列化应成功");
    let restored = deserialize_entity(&bytes).expect("无主键实体反序列化应成功");

    // Assert
    assert!(
        restored.primary_key().is_none(),
        "无主键语义应在 roundtrip 后保留"
    );
    assert_eq!(restored.fields.len(), 1, "字段数量应保持一致");
}

/// pks_db_execute 对无效 UTF-8/非 JSON 输入应返回结构化 error response，而非 null。
#[test]
fn ffi_execute_invalid_utf8_input_returns_structured_error_response() {
    // Arrange
    let handle = open_memory_handle();
    let bad = [0xff_u8, 0xfe, 0xfd];

    // Act
    let ptr = unsafe { ffi::pks_db_execute(handle, bad.as_ptr(), bad.len()) };
    let len = ffi::pks_db_result_len();
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let response: Value = serde_json::from_slice(bytes).expect("错误响应应为 JSON");

    // Assert
    assert!(!ptr.is_null(), "解析错误也应返回错误响应指针");
    assert_eq!(response["status"], json!("error"), "status 应为 error");
    assert!(
        response["error"]
            .as_str()
            .unwrap_or_default()
            .contains("JSON 解析错误"),
        "错误消息应包含 JSON 解析错误，实际: {}",
        response["error"]
    );
    unsafe { ffi::pks_db_close(handle) };
}

/// 连续 pks_db_execute 时 result_len 应反映最新响应，验证全局缓冲区覆盖语义。
#[test]
fn ffi_result_len_tracks_latest_execute_response() {
    // Arrange
    let handle = open_memory_handle();
    let bad_json = b"not-json";
    let select_missing = br#"{"operation":"select","table":"missing_table"}"#;

    // Act
    let first_ptr = unsafe { ffi::pks_db_execute(handle, bad_json.as_ptr(), bad_json.len()) };
    let first_len = ffi::pks_db_result_len();
    let second_ptr =
        unsafe { ffi::pks_db_execute(handle, select_missing.as_ptr(), select_missing.len()) };
    let second_len = ffi::pks_db_result_len();

    // Assert
    assert!(!first_ptr.is_null(), "第一次错误响应指针不应为 null");
    assert!(!second_ptr.is_null(), "第二次错误响应指针不应为 null");
    assert!(first_len > 0, "第一次响应长度应大于 0");
    assert!(second_len > 0, "第二次响应长度应大于 0");
    let latest = unsafe { std::slice::from_raw_parts(second_ptr, second_len) };
    let parsed: Value = serde_json::from_slice(latest).expect("最新响应应为 JSON");
    assert_eq!(
        parsed["table"],
        json!("missing_table"),
        "长度应对应最新响应"
    );
    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_open 对 D:\pks-tmp 下合法持久化路径应返回有效句柄。
#[test]
fn ffi_open_valid_path_under_pks_tmp_returns_non_null_handle() {
    // Arrange
    let tempdir = tempfile::Builder::new()
        .prefix("misc_ffi_")
        .tempdir_in(test_temp_root())
        .expect("创建 D:\\pks-tmp 下临时目录失败");
    let db_path = tempdir.path().join("ffi-boundary.pks");
    let path = db_path.to_str().expect("测试路径必须是 UTF-8");

    // Act
    let handle = unsafe { ffi::pks_db_open(path.as_ptr(), path.len()) };

    // Assert
    assert!(handle != 0, "合法持久化路径应返回非 null 句柄");
    unsafe { ffi::pks_db_close(handle) };
}

/// MetricsSnapshot::avg_latency_us 应覆盖零查询、整除截断和 u64::MAX 边界。
#[rstest]
#[case::zero_queries(0, u64::MAX, 0)]
#[case::truncates(3, 10, 3)]
#[case::max_value(2, u64::MAX, u64::MAX / 2)]
fn metrics_snapshot_avg_latency_handles_boundary_counts(
    #[case] query_count: u64,
    #[case] total_latency_us: u64,
    #[case] expected: u64,
) {
    // Arrange
    let snapshot = MetricsSnapshot {
        query_count,
        error_count: 0,
        total_latency_us,
    };

    // Act
    let avg = snapshot.avg_latency_us();

    // Assert
    assert_eq!(avg, expected, "平均延迟边界计算不符合预期");
}

/// record_query(false, 0) 应只增加 query/error，不应增加 total_latency_us。
#[test]
fn metrics_record_query_failure_zero_latency_counts_error_without_latency() {
    // Arrange
    let metrics = PksMetrics::new();

    // Act
    metrics.record_query(false, 0);
    let snapshot = metrics.snapshot();

    // Assert
    assert_eq!(snapshot.query_count, 1, "失败查询也应计入总查询数");
    assert_eq!(snapshot.error_count, 1, "失败查询应计入错误数");
    assert_eq!(snapshot.total_latency_us, 0, "零延迟不应增加累计延迟");
}

/// record_query 应接受 u64::MAX 延迟并在快照中精确保留该极值。
#[test]
fn metrics_record_query_u64_max_latency_is_recorded_exactly() {
    // Arrange
    let metrics = PksMetrics::new();

    // Act
    metrics.record_query(true, u64::MAX);
    let snapshot = metrics.snapshot();

    // Assert
    assert_eq!(snapshot.query_count, 1, "应记录 1 次查询");
    assert_eq!(snapshot.error_count, 0, "成功查询不应增加错误数");
    assert_eq!(snapshot.total_latency_us, u64::MAX, "极值延迟应精确保留");
}

/// AtomicU64 延迟累计溢出时应按 wrapping 语义回绕，不影响查询计数。
#[test]
fn metrics_record_query_latency_wraps_without_corrupting_counts() {
    // Arrange
    let metrics = PksMetrics::new();

    // Act
    metrics.record_query(true, u64::MAX);
    metrics.record_query(false, 1);
    let snapshot = metrics.snapshot();

    // Assert
    assert_eq!(snapshot.query_count, 2, "两次记录都应计入 query_count");
    assert_eq!(snapshot.error_count, 1, "第二次失败应计入 error_count");
    assert_eq!(
        snapshot.total_latency_us, 0,
        "u64::MAX + 1 应按 AtomicU64 回绕为 0"
    );
}

/// jsonrpc::error_with_data 应保留空消息和 object data，便于上层精确诊断。
#[test]
fn mcp_jsonrpc_error_with_data_preserves_empty_message_and_object_data() {
    // Arrange
    let id = Some(json!("req-1"));
    let data = json!({"expected": "object", "actual": null});

    // Act
    let response = jsonrpc::error_with_data(id.clone(), -32602, "", data.clone());

    // Assert
    assert_eq!(response.jsonrpc, "2.0", "JSON-RPC 版本应固定为 2.0");
    assert_eq!(response.id, id, "id 应原样回显");
    let err = response.error.expect("error_with_data 应生成 error 字段");
    assert_eq!(err.code, -32602, "错误码应保留");
    assert_eq!(err.message, "", "空错误消息应原样保留");
    assert_eq!(err.data, Some(data), "data 应原样保留");
}

/// handle_raw 对空 method 应返回 Method not found，而不是 panic 或误路由。
#[test]
fn mcp_handle_raw_empty_method_returns_method_not_found_error() {
    // Arrange
    let server = McpServer::new(pks_db::memory_db().expect("内存 DB 应可创建"));
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":""}"#;

    // Act
    let response = server.handle_raw(raw);

    // Assert
    let err = response.error.expect("空 method 应返回 JSON-RPC error");
    assert_eq!(err.code, -32601, "空 method 应走 Method not found");
    assert!(
        err.message.contains("Method not found"),
        "错误消息应说明方法不存在"
    );
}

/// tools/call 的 params 非 object 时应返回 Missing tool name 的参数错误。
#[test]
fn mcp_handle_raw_tools_call_non_object_params_reports_missing_tool_name() {
    // Arrange
    let server = McpServer::new(pks_db::memory_db().expect("内存 DB 应可创建"));
    let raw = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":42}"#;

    // Act
    let response = server.handle_raw(raw);

    // Assert
    let err = response
        .error
        .expect("非 object params 应返回 JSON-RPC error");
    assert_eq!(err.code, -32602, "参数错误码应为 -32602");
    assert!(
        err.message.contains("Missing tool name"),
        "错误消息应指出缺少工具名"
    );
}

/// 未知 tool 名称应返回 available_tools，帮助调用方修正。
#[test]
fn mcp_handle_raw_unknown_tool_reports_available_tools() {
    // Arrange
    let server = McpServer::new(pks_db::memory_db().expect("内存 DB 应可创建"));
    let raw = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ghost","arguments":{}}}"#;

    // Act
    let response = server.handle_raw(raw);

    // Assert
    let err = response.error.expect("未知 tool 应返回 JSON-RPC error");
    assert_eq!(err.code, -32602, "未知 tool 当前归类为参数错误");
    assert!(
        err.message.contains("Unknown tool: ghost"),
        "错误消息应包含未知 tool 名"
    );
    let data = err.data.expect("错误 data 应包含 available_tools");
    assert!(
        data["available_tools"]
            .as_array()
            .is_some_and(|tools| tools.contains(&json!("dsqp_execute"))),
        "available_tools 应列出 dsqp_execute"
    );
}

/// route_operation 对空 operation 应返回包含允许操作列表的错误。
#[test]
fn mcp_route_operation_empty_operation_reports_expected_operations() {
    // Arrange
    let args = json!({});

    // Act
    let err = route_operation("", &args).expect_err("空 operation 不应被路由");

    // Assert
    assert!(
        err.contains("unknown operation"),
        "错误应说明未知 operation: {err}"
    );
    assert!(
        err.contains("insert|query|update"),
        "错误应包含允许操作列表: {err}"
    );
}

/// route_operation 在 args 非 object 时仍应安全降级，query 默认路由到 Select。
#[test]
fn mcp_route_operation_query_with_non_object_args_defaults_to_select() {
    // Arrange
    let args = json!(null);

    // Act
    let op = route_operation("query", &args).expect("query + null args 应安全降级");

    // Assert
    assert_eq!(op, DsqpOperation::Select, "无查询特征时应默认 Select");
}

/// transact 未知 mode 应返回包含原始 mode 和期望列表的错误。
#[test]
fn mcp_route_transact_unknown_mode_reports_specific_error() {
    // Arrange
    let args = json!({"mode": "two_phase"});

    // Act
    let err = route_transact(&args).expect_err("未知事务 mode 应失败");

    // Assert
    assert!(err.contains("two_phase"), "错误应包含非法 mode: {err}");
    assert!(
        err.contains("saga|pipeline|begin|commit|rollback"),
        "错误应包含期望列表: {err}"
    );
}

/// parse_select 应忽略空字符串、非字符串和不完整点号字段，仅保留合法选择项。
#[test]
fn mcp_parse_select_ignores_empty_non_string_and_incomplete_dot_fields() {
    // Arrange
    let select = vec![
        json!(""),
        json!(42),
        json!("orders."),
        json!(".amount"),
        json!("name"),
        json!("orders.total"),
    ];

    // Act
    let fields = parse_select(&select, "users");

    // Assert
    assert_eq!(
        fields.len(),
        2,
        "仅 users/name 与 orders/total 两组字段有效"
    );
    assert_eq!(fields.get("users"), Some(&vec!["name".to_string()]));
    assert_eq!(fields.get("orders"), Some(&vec!["total".to_string()]));
}

/// translate_filter_value 应递归翻译 $not 内部的数学比较运算符。
#[test]
fn mcp_translate_filter_value_translates_math_inside_not() {
    // Arrange
    let filter = json!({"$not": {">=": 18, "<": 65}});

    // Act
    let translated = translate_filter_value(&filter, 0);

    // Assert
    assert_eq!(translated, json!({"$not": {"$gte": 18, "$lt": 65}}));
}

/// parse_agg_func 的别名和未知值应精确映射到预期聚合函数。
#[rstest]
#[case::count_upper("COUNT", AggregateFunction::Count)]
#[case::average_alias("average", AggregateFunction::Avg)]
#[case::mean_alias("mean", AggregateFunction::Avg)]
fn mcp_parse_agg_func_handles_aliases(#[case] raw: &str, #[case] expected: AggregateFunction) {
    // Arrange + Act
    let actual = pks_db::mcp::server::tools_translate::parse_agg_func(raw);

    // Assert
    assert_eq!(
        actual.unwrap(),
        expected,
        "聚合函数字符串 {raw} 映射不符合预期"
    );
}

/// parse_agg_func 对未知聚合函数名返回 Err（A-83-3：不再静默回退默认 Count）。
#[test]
fn mcp_parse_agg_func_unknown_returns_err() {
    let actual = pks_db::mcp::server::tools_translate::parse_agg_func("median");
    assert!(actual.is_err(), "未知聚合函数应返回 Err 而非默认 Count");
}

/// query_fingerprint 应对 filters key 排序，但保留 fields 的调用方顺序语义。
#[test]
fn approx_query_cache_fingerprint_sorts_filters_but_preserves_field_order() {
    // Arrange
    let filters_a = filters(&[("b", json!(2)), ("a", json!(1))]);
    let filters_b = filters(&[("a", json!(1)), ("b", json!(2))]);
    let fields_ab = vec!["id".to_string(), "name".to_string()];
    let fields_ba = vec!["name".to_string(), "id".to_string()];

    // Act
    let same_filters_a = query_fingerprint("users", &filters_a, &fields_ab, &[], None, false);
    let same_filters_b = query_fingerprint("users", &filters_b, &fields_ab, &[], None, false);
    let different_fields = query_fingerprint("users", &filters_b, &fields_ba, &[], None, false);

    // Assert
    assert_eq!(
        same_filters_a, same_filters_b,
        "filters key 顺序不应影响指纹"
    );
    assert_ne!(
        same_filters_b, different_fields,
        "fields 顺序当前应参与指纹语义"
    );
}

/// query_fingerprint 对空 table/filters/fields 应给出稳定的冒号分隔边界值。
#[test]
fn approx_query_cache_fingerprint_empty_inputs_has_stable_shape() {
    // Arrange
    let filters = HashMap::new();
    let fields = Vec::new();

    // Act
    let fp = query_fingerprint("", &filters, &fields, &[], None, false);

    // Assert
    assert_eq!(
        fp, ":{}:::none:false",
        "空输入指纹应保留 table/filter/fields/order/page/distinct 六段结构"
    );
}

/// cache_put 少于 10 行数据时应跳过写入，避免小结果污染近似缓存。
#[test]
#[serial]
fn approx_query_cache_put_under_ten_rows_skips_storage() {
    // Arrange（D3：用本地 ApproxQueryCache 实例，不再依赖全局 global_cache）
    let cache = ApproxQueryCache::new();
    cache.clear();
    cache.configure(60, 10);
    let observers = Arc::new(ObserverSystem::new());
    let table = unique("approx_small");
    let query_filters = filters(&[("age", json!({"$gte": 18}))]);
    let fields = vec!["id".to_string()];

    // Act
    cache.put(
        &observers,
        &table,
        &query_filters,
        &fields,
        &[],
        None,
        false,
        rows(9),
        9,
    );
    let got = cache.get(&table, &query_filters, &fields, &[], None, false);

    // Assert
    assert!(got.is_none(), "少于 10 行的结果不应进入近似缓存");
    cache.clear();
}

/// calculate_sample_size 在 population=0 时应返回 0，避免对空输入制造虚假样本量。
#[test]
fn approximate_calculate_sample_size_zero_population_returns_zero() {
    // Arrange + Act
    let sample_size = calculate_sample_size(1.0, 0.99, 0);

    // Assert
    assert_eq!(sample_size, 0, "空总体的样本量应为 0");
}

/// calculate_sample_size 对极端 precision 应 clamp 到安全范围并不超过总体大小。
#[rstest]
#[case::zero_precision(0.0, 100)]
#[case::one_precision(1.0, 100)]
#[case::negative_precision(-1.0, 100)]
#[case::over_one_precision(2.0, 100)]
fn approximate_calculate_sample_size_extreme_precision_is_bounded(
    #[case] precision: f64,
    #[case] population: usize,
) {
    // Arrange + Act
    let sample_size = calculate_sample_size(precision, 0.95, population);

    // Assert
    assert!(sample_size <= population, "样本量不应超过总体大小");
    assert!(
        sample_size >= 30 || population < 30,
        "非空总体应遵守最小样本量下界"
    );
}

/// 显式 u64::MAX 种子的均匀/水塘/分层采样应可复现且不 panic。
#[test]
fn approximate_sampling_with_u64_max_seed_is_reproducible() {
    // Arrange
    let data = sample_values(90);

    // Act
    let uniform_a = uniform_sample_with_seed(&data, 12, u64::MAX);
    let uniform_b = uniform_sample_with_seed(&data, 12, u64::MAX);
    let reservoir_a = reservoir_sample_with_seed(&data, 12, u64::MAX);
    let reservoir_b = reservoir_sample_with_seed(&data, 12, u64::MAX);
    let stratified_a = stratified_sample_with_seed(&data, 12, "group", u64::MAX);
    let stratified_b = stratified_sample_with_seed(&data, 12, "group", u64::MAX);

    // Assert
    assert_eq!(uniform_a, uniform_b, "u64::MAX 种子的 uniform 采样应可复现");
    assert_eq!(
        reservoir_a, reservoir_b,
        "u64::MAX 种子的 reservoir 采样应可复现"
    );
    assert_eq!(
        stratified_a, stratified_b,
        "u64::MAX 种子的 stratified 采样应可复现"
    );
    assert_eq!(uniform_a.len(), 12, "uniform 样本大小应符合请求");
    assert_eq!(reservoir_a.len(), 12, "reservoir 样本大小应符合请求");
    assert_eq!(stratified_a.len(), 12, "stratified 样本大小应符合请求");
}

/// sample_with_strategy 在 Stratified 但未提供字段时应回退均匀采样，样本大小保持有界。
#[test]
fn approximate_sample_with_strategy_stratified_without_field_falls_back_to_uniform() {
    // Arrange
    let data = sample_values(40);

    // Act
    let sample = sample_with_strategy(&data, 7, &SamplingStrategy::Stratified, None);

    // Assert
    assert_eq!(
        sample.len(),
        7,
        "无 stratify_field 时应回退均匀采样并保持请求大小"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// 对任意小字段集合，字段顺序变化不应影响 cache::fingerprint 的 fields 指纹部分。
    #[test]
    fn prop_fingerprint_field_order_is_canonical(field_names in proptest::collection::vec("[a-z]{1,8}", 0..8)) {
        // Arrange
        let filters = HashMap::new();
        let mut left = HashMap::new();
        left.insert("t".to_string(), field_names.clone());
        let mut reversed = field_names.clone();
        reversed.reverse();
        let mut right = HashMap::new();
        right.insert("t".to_string(), reversed);

        // Act
        let fp_left = fingerprint("select", "t", &filters, &left);
        let fp_right = fingerprint("select", "t", &filters, &right);

        // Assert
        prop_assert_eq!(fp_left, fp_right, "字段顺序规范化不变量失败");
    }

    /// 对任意小输入，query_fingerprint 应与 filters 插入顺序无关。
    #[test]
    fn prop_approx_query_fingerprint_filter_order_invariant(a in 0i64..1000, b in 0i64..1000) {
        // Arrange
        let filters_ab = filters(&[("a", json!(a)), ("b", json!(b))]);
        let filters_ba = filters(&[("b", json!(b)), ("a", json!(a))]);
        let fields = vec!["id".to_string()];

        // Act
        let fp_ab = query_fingerprint("t", &filters_ab, &fields, &[], None, false);
        let fp_ba = query_fingerprint("t", &filters_ba, &fields, &[], None, false);

        // Assert
        prop_assert_eq!(fp_ab, fp_ba, "近似查询缓存 filters 排序不变量失败");
    }

    /// 任意小样本参数下，策略采样结果长度不得超过输入长度。
    #[test]
    fn prop_sample_with_strategy_never_exceeds_input_len(len in 0usize..64, sample_size in 0usize..96) {
        // Arrange
        let data = sample_values(len);
        let strategies = [SamplingStrategy::Uniform, SamplingStrategy::Reservoir, SamplingStrategy::Stratified];

        // Act + Assert
        for strategy in strategies {
            let sample = sample_with_strategy(&data, sample_size, &strategy, Some("group"));
            prop_assert!(
                sample.len() <= data.len(),
                "采样结果长度 {} 不得超过输入长度 {}，策略 {:?}",
                sample.len(),
                data.len(),
                strategy
            );
        }
    }
}
