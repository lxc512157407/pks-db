//! field_index/manager.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/bitcask/field_index/manager.rs（234 行）。
//! 覆盖 FieldIndexManager 的全部 public API：
//! - **new / indexed_fields / has_field_index**：构造与查询
//! - **insert_record**：JSON 路径 + bincode 路径 + 边界（空/无索引字段/非对象 JSON）
//! - **remove_record**：JSON 路径 + bincode 路径
//! - **remove_by_ptr**：反向索引 O(1) 删除
//! - **query_eq**：命中 / 未命中 / 非索引字段
//! - **query_and**：空条件 / 单条件 / 多条件交集 / 短路
//! - **query_or**：空条件 / 多条件并集
//! - **query_not**：补集
//! - **clear / get_field_index / rebuild_from_records**

use pks_db::storage::bitcask::field_index::FieldIndexManager;
use serde_json::json;
use std::collections::HashSet;

// ====================================================================
// 辅助：构造 bincode v1 wire-format payload
// ====================================================================

/// 变体 tag（u32 LE）
const V_NULL: u32 = 0;
const V_BOOL: u32 = 1;
const V_I64: u32 = 2;
const V_U64: u32 = 3;
const V_F64: u32 = 4;
const V_STRING: u32 = 5;

/// 构造一条 bincode 格式记录
/// 格式：FORMAT_BINCODE | key(8B) | vec_len(8B) | [name_len(8B) | name | val_tag(4B) | val_data]
fn bincode_record(key: i64, fields: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut buf = vec![0x01u8]; // FORMAT_BINCODE
    buf.extend_from_slice(&key.to_le_bytes()); // key
    buf.extend_from_slice(&(fields.len() as u64).to_le_bytes()); // vec_len
    for (name, val) in fields {
        buf.extend_from_slice(&(name.len() as u64).to_le_bytes()); // name_len
        buf.extend_from_slice(name.as_bytes()); // name
        buf.extend_from_slice(val); // pre-encoded value (tag + data)
    }
    buf
}

/// 编码 string 值（tag + len + data）
fn enc_string(s: &str) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&V_STRING.to_le_bytes());
    buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf
}

/// 编码 i64 值（tag + 8B）
fn enc_i64(v: i64) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&V_I64.to_le_bytes());
    buf.extend_from_slice(&v.to_le_bytes());
    buf
}

/// 编码 bool 值（tag + 1B）
fn enc_bool(v: bool) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&V_BOOL.to_le_bytes());
    buf.push(if v { 1 } else { 0 });
    buf
}

/// 编码 null 值（tag only）
fn enc_null() -> Vec<u8> {
    V_NULL.to_le_bytes().to_vec()
}

// ====================================================================
// new + indexed_fields + has_field_index
// ====================================================================

/// new 后 indexed_fields 返回构造时指定的字段。
#[test]
fn new_returns_configured_indexed_fields() {
    let mgr = FieldIndexManager::new(&["name".into(), "age".into()]);

    let fields = mgr.indexed_fields();
    assert_eq!(fields.len(), 2);
    assert!(fields.contains(&"name".to_string()));
    assert!(fields.contains(&"age".to_string()));
}

/// new 后无数据时 has_field_index 返回 false（索引存在但无数据）。
#[test]
fn has_field_index_false_before_insert() {
    let mgr = FieldIndexManager::new(&["name".into()]);
    assert!(!mgr.has_field_index("name"));
}

/// has_field_index 对非索引字段返回 false。
#[test]
fn has_field_index_false_for_non_indexed() {
    let mgr = FieldIndexManager::new(&["name".into()]);
    assert!(!mgr.has_field_index("email"));
}

// ====================================================================
// insert_record — JSON 路径
// ====================================================================

/// JSON 插入后 query_eq 能查到。
#[test]
fn insert_json_then_query_eq_finds_record() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    let json = json!({"name": "alice", "age": 30}).to_string();
    mgr.insert_record(json.as_bytes(), 100);

    let result = mgr.query_eq("name", &json!("alice"));
    assert!(result.contains(&100));
}

/// JSON 插入多个记录到同一字段值 → query_eq 返回全部。
#[test]
fn insert_json_multiple_records_same_value() {
    let mut mgr = FieldIndexManager::new(&["city".into()]);
    mgr.insert_record(br#"{"city":"NYC"}"#, 1);
    mgr.insert_record(br#"{"city":"NYC"}"#, 2);
    mgr.insert_record(br#"{"city":"LA"}"#, 3);

    let nyc = mgr.query_eq("city", &json!("NYC"));
    assert_eq!(nyc.len(), 2);
    assert!(nyc.contains(&1));
    assert!(nyc.contains(&2));
}

/// JSON 非索引字段不被索引。
#[test]
fn insert_json_skips_non_indexed_fields() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"bob","email":"bob@x.com"}"#, 1);

    assert!(mgr.query_eq("email", &json!("bob@x.com")).is_empty());
}

/// 空字节 → no-op。
#[test]
fn insert_json_empty_bytes_is_noop() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(&[], 1);
    assert!(mgr.query_eq("name", &json!("any")).is_empty());
}

/// 无索引字段配置 → no-op。
#[test]
fn insert_json_with_no_indexed_fields_is_noop() {
    let mut mgr = FieldIndexManager::new(&[]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);
    assert!(mgr.query_eq("name", &json!("alice")).is_empty());
}

/// 非法 JSON → no-op（不 panic）。
#[test]
fn insert_json_invalid_bytes_is_noop() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(b"not valid json {{{", 1);
    assert!(mgr.query_eq("name", &json!("any")).is_empty());
}

/// JSON 非 object（如数组）→ no-op。
#[test]
fn insert_json_non_object_is_noop() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(b"[1,2,3]", 1);
    assert!(mgr.query_eq("name", &json!("any")).is_empty());
}

/// JSON 数值字段规范化后可查。
#[test]
fn insert_json_numeric_value_normalized() {
    let mut mgr = FieldIndexManager::new(&["age".into()]);
    mgr.insert_record(br#"{"age":30}"#, 1);

    let result = mgr.query_eq("age", &json!(30));
    assert!(result.contains(&1), "数值 30 应能查到");
}

/// JSON bool 字段规范化后可查。
#[test]
fn insert_json_bool_value_normalized() {
    let mut mgr = FieldIndexManager::new(&["active".into()]);
    mgr.insert_record(br#"{"active":true}"#, 1);

    let result = mgr.query_eq("active", &json!(true));
    assert!(result.contains(&1));
}

/// JSON null 字段规范化为 "null"。
#[test]
fn insert_json_null_value_normalized() {
    let mut mgr = FieldIndexManager::new(&["note".into()]);
    mgr.insert_record(br#"{"note":null}"#, 1);

    let result = mgr.query_eq("note", &json!(null));
    assert!(result.contains(&1));
}

// ====================================================================
// insert_record — bincode 路径
// ====================================================================

/// bincode 格式：string 值字段可索引。
#[test]
fn insert_bincode_string_value_indexed() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    let payload = bincode_record(42, &[("name", enc_string("alice"))]);
    mgr.insert_record(&payload, 200);

    let result = mgr.query_eq("name", &json!("alice"));
    assert!(
        result.contains(&200),
        "bincode string 值应可查到，实际 {:?}",
        result
    );
}

/// bincode 格式：i64 值字段可索引。
#[test]
fn insert_bincode_i64_value_indexed() {
    let mut mgr = FieldIndexManager::new(&["count".into()]);
    let payload = bincode_record(1, &[("count", enc_i64(99))]);
    mgr.insert_record(&payload, 300);

    let result = mgr.query_eq("count", &json!(99));
    assert!(result.contains(&300));
}

/// bincode 格式：bool 值字段可索引。
#[test]
fn insert_bincode_bool_value_indexed() {
    let mut mgr = FieldIndexManager::new(&["flag".into()]);
    let payload = bincode_record(1, &[("flag", enc_bool(true))]);
    mgr.insert_record(&payload, 400);

    let result = mgr.query_eq("flag", &json!(true));
    assert!(result.contains(&400));
}

/// bincode 格式：null 值字段规范化为 "null"。
#[test]
fn insert_bincode_null_value_indexed() {
    let mut mgr = FieldIndexManager::new(&["opt".into()]);
    let payload = bincode_record(1, &[("opt", enc_null())]);
    mgr.insert_record(&payload, 500);

    let result = mgr.query_eq("opt", &json!(null));
    assert!(result.contains(&500));
}

/// bincode 格式：非索引字段被跳过，不影响索引字段。
#[test]
fn insert_bincode_skips_non_indexed_fields() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    let payload = bincode_record(
        1,
        &[
            ("name", enc_string("bob")),
            ("email", enc_string("bob@x.com")),
        ],
    );
    mgr.insert_record(&payload, 600);

    assert!(mgr.query_eq("name", &json!("bob")).contains(&600));
    assert!(mgr.query_eq("email", &json!("bob@x.com")).is_empty());
}

/// bincode 格式：截断数据不 panic（cursor 提前返回 None）。
#[test]
fn insert_bincode_truncated_data_no_panic() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    // 只有 FORMAT_BINCODE + 部分 key，不足以解析
    let truncated = vec![0x01u8, 0, 0, 0];
    mgr.insert_record(&truncated, 700);
    // 不应 panic，也不应有数据
    assert!(mgr.query_eq("name", &json!("any")).is_empty());
}

// ====================================================================
// remove_record — JSON 路径
// ====================================================================

/// JSON remove_record 移除指定记录。
#[test]
fn remove_json_record_removes_from_index() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);
    mgr.insert_record(br#"{"name":"alice"}"#, 2);
    assert_eq!(mgr.query_eq("name", &json!("alice")).len(), 2);

    mgr.remove_record(br#"{"name":"alice"}"#, 1);
    let result = mgr.query_eq("name", &json!("alice"));
    assert_eq!(result.len(), 1);
    assert!(result.contains(&2));
}

/// remove_record 空字节 → no-op。
#[test]
fn remove_record_empty_bytes_is_noop() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);
    mgr.remove_record(&[], 1);
    assert!(mgr.query_eq("name", &json!("alice")).contains(&1));
}

/// remove_record 无索引字段 → no-op。
#[test]
fn remove_record_no_indexed_fields_is_noop() {
    let mut mgr = FieldIndexManager::new(&[]);
    mgr.remove_record(br#"{"name":"alice"}"#, 1);
    // 不 panic 即可
}

// ====================================================================
// remove_record — bincode 路径（走 remove_by_ptr）
// ====================================================================

/// bincode remove_record 通过 remove_by_ptr 移除。
#[test]
fn remove_bincode_record_removes_from_index() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    let payload = bincode_record(1, &[("name", enc_string("alice"))]);
    mgr.insert_record(&payload, 800);
    assert!(mgr.query_eq("name", &json!("alice")).contains(&800));

    mgr.remove_record(&payload, 800);
    assert!(mgr.query_eq("name", &json!("alice")).is_empty());
}

// ====================================================================
// remove_by_ptr
// ====================================================================

/// remove_by_ptr 通过反向索引直接删除。
#[test]
fn remove_by_ptr_deletes_via_reverse_index() {
    let mut mgr = FieldIndexManager::new(&["name".into(), "city".into()]);
    mgr.insert_record(br#"{"name":"alice","city":"NYC"}"#, 1);

    assert!(mgr.query_eq("name", &json!("alice")).contains(&1));
    assert!(mgr.query_eq("city", &json!("NYC")).contains(&1));

    mgr.remove_by_ptr(1);

    assert!(mgr.query_eq("name", &json!("alice")).is_empty());
    assert!(mgr.query_eq("city", &json!("NYC")).is_empty());
}

/// remove_by_ptr 对不存在的 ptr → no-op。
#[test]
fn remove_by_ptr_nonexistent_is_noop() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);
    mgr.remove_by_ptr(999); // 不存在
    assert!(mgr.query_eq("name", &json!("alice")).contains(&1));
}

// ====================================================================
// query_eq
// ====================================================================

/// query_eq 对不存在的值返回空集。
#[test]
fn query_eq_nonexistent_value_returns_empty() {
    let mgr = FieldIndexManager::new(&["name".into()]);
    assert!(mgr.query_eq("name", &json!("nobody")).is_empty());
}

/// query_eq 对非索引字段返回空集。
#[test]
fn query_eq_non_indexed_field_returns_empty() {
    let mgr = FieldIndexManager::new(&["name".into()]);
    assert!(mgr.query_eq("email", &json!("x")).is_empty());
}

// ====================================================================
// query_and
// ====================================================================

/// query_and 空条件 → 空集。
#[test]
fn query_and_empty_conditions_returns_empty() {
    let mgr = FieldIndexManager::new(&["name".into()]);
    assert!(mgr.query_and(&[]).is_empty());
}

/// query_and 单条件 = query_eq。
#[test]
fn query_and_single_condition_equals_query_eq() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);
    mgr.insert_record(br#"{"name":"bob"}"#, 2);

    let result = mgr.query_and(&[("name", &json!("alice"))]);
    assert_eq!(result.len(), 1);
    assert!(result.contains(&1));
}

/// query_and 多条件交集。
#[test]
fn query_and_multiple_conditions_intersect() {
    let mut mgr = FieldIndexManager::new(&["name".into(), "city".into()]);
    mgr.insert_record(br#"{"name":"alice","city":"NYC"}"#, 1);
    mgr.insert_record(br#"{"name":"alice","city":"LA"}"#, 2);
    mgr.insert_record(br#"{"name":"bob","city":"NYC"}"#, 3);

    let result = mgr.query_and(&[("name", &json!("alice")), ("city", &json!("NYC"))]);
    assert_eq!(result.len(), 1);
    assert!(result.contains(&1));
}

/// query_and 无交集时短路返回空集。
#[test]
fn query_and_no_intersection_short_circuits() {
    let mut mgr = FieldIndexManager::new(&["name".into(), "city".into()]);
    mgr.insert_record(br#"{"name":"alice","city":"NYC"}"#, 1);

    let result = mgr.query_and(&[("name", &json!("alice")), ("city", &json!("LA"))]);
    assert!(result.is_empty());
}

// ====================================================================
// query_or
// ====================================================================

/// query_or 空条件 → 空集。
#[test]
fn query_or_empty_conditions_returns_empty() {
    let mgr = FieldIndexManager::new(&["name".into()]);
    assert!(mgr.query_or(&[]).is_empty());
}

/// query_or 多条件并集。
#[test]
fn query_or_multiple_conditions_union() {
    let mut mgr = FieldIndexManager::new(&["name".into(), "city".into()]);
    mgr.insert_record(br#"{"name":"alice","city":"NYC"}"#, 1);
    mgr.insert_record(br#"{"name":"bob","city":"LA"}"#, 2);
    mgr.insert_record(br#"{"name":"carol","city":"SF"}"#, 3);

    let result = mgr.query_or(&[("name", &json!("alice")), ("city", &json!("LA"))]);
    assert_eq!(result.len(), 2);
    assert!(result.contains(&1));
    assert!(result.contains(&2));
}

// ====================================================================
// query_not
// ====================================================================

/// query_not 返回不匹配的记录。
#[test]
fn query_not_returns_complement() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);
    mgr.insert_record(br#"{"name":"bob"}"#, 2);
    mgr.insert_record(br#"{"name":"carol"}"#, 3);

    let all: HashSet<u64> = [1u64, 2, 3].into_iter().collect();
    let result = mgr.query_not("name", &json!("alice"), &all);
    assert_eq!(result.len(), 2);
    assert!(result.contains(&2));
    assert!(result.contains(&3));
}

/// query_not 全部不匹配 → 返回全部。
#[test]
fn query_not_all_pass_when_none_match() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);
    mgr.insert_record(br#"{"name":"bob"}"#, 2);

    let all: HashSet<u64> = [1u64, 2].into_iter().collect();
    let result = mgr.query_not("name", &json!("nobody"), &all);
    assert_eq!(result.len(), 2);
}

// ====================================================================
// clear
// ====================================================================

/// clear 清空所有索引和反向索引。
#[test]
fn clear_empties_all_indexes() {
    let mut mgr = FieldIndexManager::new(&["name".into(), "city".into()]);
    mgr.insert_record(br#"{"name":"alice","city":"NYC"}"#, 1);

    mgr.clear();

    assert!(mgr.query_eq("name", &json!("alice")).is_empty());
    assert!(mgr.query_eq("city", &json!("NYC")).is_empty());
    // clear 后 remove_by_ptr 对旧 ptr 无效（反向索引已清）
    mgr.remove_by_ptr(1); // 不应 panic
}

// ====================================================================
// get_field_index
// ====================================================================

/// get_field_index 返回已索引字段的引用。
#[test]
fn get_field_index_returns_some_for_indexed() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);

    let idx = mgr.get_field_index("name");
    assert!(idx.is_some());
    assert!(idx.unwrap().query_eq("alice").contains(&1));
}

/// get_field_index 对无数据的索引字段返回 None。
#[test]
fn get_field_index_none_for_uninserted() {
    let mgr = FieldIndexManager::new(&["name".into()]);
    assert!(mgr.get_field_index("name").is_none());
}

// ====================================================================
// rebuild_from_records
// ====================================================================

/// rebuild_from_records 清空后从记录列表重建。
#[test]
fn rebuild_from_records_repopulates_index() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"old"}"#, 1);

    let records: Vec<(Vec<u8>, u64)> = vec![
        (br#"{"name":"alice"}"#.to_vec(), 10),
        (br#"{"name":"bob"}"#.to_vec(), 20),
    ];
    mgr.rebuild_from_records(&records);

    // 旧数据应被清除
    assert!(mgr.query_eq("name", &json!("old")).is_empty());
    // 新数据应存在
    assert!(mgr.query_eq("name", &json!("alice")).contains(&10));
    assert!(mgr.query_eq("name", &json!("bob")).contains(&20));
}

/// rebuild_from_records 空列表 → 仅清空。
#[test]
fn rebuild_from_empty_records_clears_index() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);

    mgr.rebuild_from_records(&[]);
    assert!(mgr.query_eq("name", &json!("alice")).is_empty());
}

// ====================================================================
// has_field_index（插入后）
// ====================================================================

/// 插入后 has_field_index 对已索引且有数据的字段返回 true。
#[test]
fn has_field_index_true_after_insert() {
    let mut mgr = FieldIndexManager::new(&["name".into()]);
    mgr.insert_record(br#"{"name":"alice"}"#, 1);
    assert!(mgr.has_field_index("name"));
}
