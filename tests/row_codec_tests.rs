#![allow(clippy::field_reassign_with_default)]
#![allow(clippy::cognitive_complexity)]
//! bitcask_backend/serialize/row_codec.rs 专项覆盖测试
//!
//! 铁律 17 §4：通过 `#[doc(hidden)] pub` 暴露的私有函数直接测试（与 fast_scan 同模式）。
//! 覆盖所有 6 个 pub 函数 + 私有辅助函数 serialize_row_inner / deserialize_row_with_schema
//! 的全部判分分支：
//!   - serialize_row / serialize_row_safe / serialize_row_v2（编码方向）
//!   - deserialize_row / deserialize_row_shared（解码方向，含 3 路格式分发）
//!   - deserialize_row_json（JSON 回退，含 B70 key 缺失修复 + H95 字段排序）
//!
//! 格式约定（与源码一致）：
//!   FORMAT_V2      = 0x02  -> [fmt 1B][key 8B LE][bitmap 8B LE][values]
//!   FORMAT_BINCODE = 0x01  -> [fmt 1B][key 8B LE][num_fields 4B LE][name_len 2B + name + value]*
//!   JSON 回退      -> 任意其它首字节，整段按 serde_json::Value::Object 解析

use std::sync::Arc;

use pks_db::storage::bitcask::format::FORMAT_BINCODE;
use pks_db::storage::bitcask_backend::serialize::row_codec::{
    deserialize_row, deserialize_row_json, deserialize_row_shared, serialize_row,
    serialize_row_safe, serialize_row_v2,
};
use pks_db::storage::pks_backend::{CompactValue, Row, SmallStr};

/// binary_codec 模块对外的 V2 格式常量，与 row_codec 内部用的一致
const FORMAT_V2: u8 = 0x02;
/// P2: schema 驱动无 tag 格式——有 schema 时省掉每 value 的 1B tag
const FORMAT_V3: u8 = 0x03;

// ════════════════════════════════════════════════════════════════════════
// 辅助构造
// ════════════════════════════════════════════════════════════════════════

fn make_row(key: i64, names: &[&str], values: &[CompactValue]) -> Row {
    Row {
        key,
        field_names: Arc::new(names.iter().map(|s| s.to_string()).collect()),
        values: values.iter().cloned().collect(),
     system_values: std::collections::HashMap::new()}
}

// ════════════════════════════════════════════════════════════════════════
// serialize_row —— 入口函数，schema_available 恒为 true
// ════════════════════════════════════════════════════════════════════════

/// 空 field_names 时走自描述（FORMAT_BINCODE）路径
#[test]
fn serialize_row_empty_field_names_uses_self_describing() {
    let row = make_row(7, &[], &[]);

    let bytes = serialize_row(&row, "t");

    assert_eq!(bytes[0], FORMAT_BINCODE, "空 schema 应使用自描述格式");
    let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
    assert_eq!(key, 7);
}

/// 非空 field_names 时走 V2 路径（schema_available=true）
#[test]
fn serialize_row_non_empty_field_names_uses_v2() {
    let row = make_row(
        11,
        &["id", "name"],
        &[CompactValue::I64(1), CompactValue::Null],
    );

    let bytes = serialize_row(&row, "t");

    assert_eq!(bytes[0], FORMAT_V3, "非空 schema 应使用 V3 格式（P2 schema 驱动无 tag）");
    let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
    assert_eq!(key, 11);
}

// ════════════════════════════════════════════════════════════════════════
// serialize_row_safe —— schema_available 参数控制
// ════════════════════════════════════════════════════════════════════════

/// schema_available=false 强制自描述格式（即使 field_names 非空）
#[test]
fn serialize_row_safe_unavailable_forces_self_describing() {
    let row = make_row(3, &["x"], &[CompactValue::I64(3)]);

    let bytes = serialize_row_safe(&row, false);

    assert_eq!(
        bytes[0], FORMAT_BINCODE,
        "schema_available=false 应强制自描述"
    );
}

/// schema_available=true + 空 field_names 仍走自描述
#[test]
fn serialize_row_safe_available_with_empty_field_names_uses_self_describing() {
    let row = make_row(99, &[], &[]);

    let bytes = serialize_row_safe(&row, true);

    assert_eq!(bytes[0], FORMAT_BINCODE);
}

/// schema_available=true + 非空 field_names 走 V3（P2 schema 驱动格式）
#[test]
fn serialize_row_safe_available_with_schema_uses_v3() {
    let row = make_row(5, &["a"], &[CompactValue::Bool(true)]);

    let bytes = serialize_row_safe(&row, true);

    assert_eq!(bytes[0], FORMAT_V3);
}

// ════════════════════════════════════════════════════════════════════════
// serialize_row_v2 —— bitmap 编码
// ════════════════════════════════════════════════════════════════════════

/// 全 Null 值 → bitmap=0，无 payload
#[test]
fn serialize_row_v2_all_nulls_bitmap_zero() {
    let row = make_row(
        1,
        &["a", "b", "c"],
        &[CompactValue::Null, CompactValue::Null, CompactValue::Null],
    );
    let names = vec!["a".to_string(), "b".to_string(), "c".to_string()];

    let bytes = serialize_row_v2(&row, &names);

    assert_eq!(bytes[0], FORMAT_V2);
    let bitmap = u64::from_le_bytes(bytes[9..17].try_into().unwrap());
    assert_eq!(bitmap, 0, "全 Null 时 bitmap 应为 0");
    assert_eq!(bytes.len(), 17, "无 payload 时总长 = 1+8+8");
}

/// Null 与非 Null 混合 → bitmap 标记非空槽位
#[test]
fn serialize_row_v2_mixed_nulls_and_values_sets_correct_bitmap() {
    let row = make_row(
        2,
        &["a", "b", "c"],
        &[
            CompactValue::I64(10),
            CompactValue::Null,
            CompactValue::Bool(true),
        ],
    );
    let names = vec!["a".to_string(), "b".to_string(), "c".to_string()];

    let bytes = serialize_row_v2(&row, &names);

    let bitmap = u64::from_le_bytes(bytes[9..17].try_into().unwrap());
    // bit0 (a) 与 bit2 (c) 置位，bit1 (b) 清零
    assert_eq!(bitmap, 0b101);
}

/// values 数量超过 field_names → 多余值被截断
#[test]
fn serialize_row_v2_truncates_extra_values_beyond_num_fields() {
    let row = make_row(
        4,
        &["only"],
        &[
            CompactValue::I64(1),
            // 模拟 row.values 比 field_names 多
        ],
    );
    // 强制构造 values 比 field_names 多一项
    let mut row_extra = row;
    row_extra.values.push(CompactValue::I64(999));
    let names = vec!["only".to_string()];

    let bytes = serialize_row_v2(&row_extra, &names);

    // i >= num_fields 时 break，第二项不被编码
    let bitmap = u64::from_le_bytes(bytes[9..17].try_into().unwrap());
    assert_eq!(bitmap, 0b1, "只应编码第一个字段");
}

// ════════════════════════════════════════════════════════════════════════
// deserialize_row_json —— JSON 回退路径
// ════════════════════════════════════════════════════════════════════════

/// 空字节 → None（from_slice 失败）
#[test]
fn deserialize_row_json_empty_bytes_returns_none() {
    assert!(deserialize_row_json(b"").is_none());
}

/// 非法 JSON → None
#[test]
fn deserialize_row_json_invalid_json_returns_none() {
    assert!(deserialize_row_json(b"{not json}").is_none());
}

/// JSON 数组（非对象）→ None（as_object 返回 None）
#[test]
fn deserialize_row_json_non_object_returns_none() {
    assert!(deserialize_row_json(b"[1,2,3]").is_none());
}

/// B70 修复路径：缺少 key 字段 → None（不静默用 0）
#[test]
fn deserialize_row_json_missing_key_returns_none() {
    let json = br#"{"name":"Alice"}"#;
    assert!(deserialize_row_json(json).is_none());
}

/// key 存在但非整数 → None
#[test]
fn deserialize_row_json_non_integer_key_returns_none() {
    let json = br#"{"key":"not-a-number"}"#;
    assert!(deserialize_row_json(json).is_none());
}

/// H95 修复路径：字段名按字母序排序（确保跨平台确定顺序）
#[test]
fn deserialize_row_json_sorts_field_names_alphabetically() {
    // 故意以非字母序传入
    let json = br#"{"key":42,"zebra":"z","apple":"a","mango":"m"}"#;

    let row = deserialize_row_json(json).expect("应解析成功");

    assert_eq!(row.key, 42);
    // field_names 必须按字母序：apple < mango < zebra < key（key 排在字母序中而非首）
    assert_eq!(&*row.field_names, &["apple", "key", "mango", "zebra"]);
}

/// 多种值类型（Null/Bool/I64/F64/String）正确转换
#[test]
fn deserialize_row_json_converts_various_value_types() {
    let json = br#"{"key":1,"b":true,"n":null,"s":"hi"}"#;

    let row = deserialize_row_json(json).expect("应解析成功");

    // 字段按字母序：b < key < n < s
    let idx = |name: &str| {
        row.field_names
            .iter()
            .position(|f| f == name)
            .unwrap_or_else(|| panic!("字段 {} 应存在", name))
    };
    match &row.values[idx("b")] {
        CompactValue::Bool(v) => assert!(*v),
        other => panic!("b 应为 Bool(true), 实际: {:?}", other),
    }
    assert!(matches!(row.values[idx("n")], CompactValue::Null));
    match &row.values[idx("s")] {
        CompactValue::SmallStr(s) => assert_eq!(s.as_str(), "hi"),
        CompactValue::String(s) => assert_eq!(s.as_str(), "hi"),
        other => panic!("s 应为字符串, 实际: {:?}", other),
    }
}

// ════════════════════════════════════════════════════════════════════════
// deserialize_row —— 无 schema 版本（shared_fn 始终为空）
// ════════════════════════════════════════════════════════════════════════

/// 空字节 → None
#[test]
fn deserialize_row_empty_bytes_returns_none() {
    assert!(deserialize_row(&[], "t").is_none());
}

/// 自描述字节 → 行复原（不依赖 schema）
#[test]
fn deserialize_row_self_describing_bytes_round_trips() {
    let original = make_row(
        123,
        &["id", "name"],
        &[CompactValue::I64(123), CompactValue::Bool(false)],
    );
    let bytes = serialize_row_safe(&original, false);

    let decoded = deserialize_row(&bytes, "t").expect("应反序列化成功");

    assert_eq!(decoded.key, 123);
    assert_eq!(decoded.field_names.len(), 2);
    assert_eq!(decoded.values.len(), 2);
}

/// 未知首字节 → JSON 回退路径
#[test]
fn deserialize_row_unknown_format_falls_back_to_json() {
    let json = br#"{"key":5,"v":7}"#;

    let row = deserialize_row(json, "t").expect("未知格式应回退 JSON");

    assert_eq!(row.key, 5);
}

/// V2 字节但长度 ≤ 17（不满足 > 17 条件）→ 走 JSON 回退（或 None）
#[test]
fn deserialize_row_v2_too_short_does_not_decode_as_v2() {
    // FORMAT_V2 + key(8) = 9B，远小于 17B 阈值
    let mut bytes = vec![FORMAT_V2];
    bytes.extend_from_slice(&42i64.to_le_bytes());

    // 这种短字节既不满足 V2 也不满足 BINCODE，会落入 JSON 回退；
    // JSON 解析 "[2, 42...]" 非 object，返回 None
    assert!(deserialize_row(&bytes, "t").is_none());
}

// ════════════════════════════════════════════════════════════════════════
// deserialize_row_shared —— shared_fn 控制字段名复用
// ════════════════════════════════════════════════════════════════════════

/// 空字节 → None
#[test]
fn deserialize_row_shared_empty_bytes_returns_none() {
    let shared = Arc::new(Vec::new());
    assert!(deserialize_row_shared(&[], &shared).is_none());
}

/// 自描述字节 + shared_fn 长度匹配 → 复用 shared_fn（跳过内嵌字段名）
#[test]
fn deserialize_row_shared_self_describing_with_matching_shared_fn() {
    let shared: Arc<Vec<String>> = Arc::new(vec!["id".to_string(), "name".to_string()]);
    let original = make_row(
        7,
        &["id", "name"],
        &[CompactValue::I64(7), CompactValue::Bool(true)],
    );
    let bytes = serialize_row_safe(&original, false);

    let decoded = deserialize_row_shared(&bytes, &shared).expect("shared_fn 匹配时应成功");

    assert_eq!(decoded.key, 7);
    // shared_fn 复用：Arc 指针相等
    assert!(
        Arc::ptr_eq(&decoded.field_names, &shared),
        "shared_fn 匹配时应复用 Arc 指针"
    );
}

/// 自描述字节 + shared_fn 长度不匹配 → 使用内嵌字段名
#[test]
fn deserialize_row_shared_self_describing_with_mismatched_shared_fn() {
    // shared_fn 长度 1，但编码端是 2 个字段
    let shared: Arc<Vec<String>> = Arc::new(vec!["different".to_string()]);
    let original = make_row(
        9,
        &["a", "b"],
        &[CompactValue::I64(9), CompactValue::I64(10)],
    );
    let bytes = serialize_row_safe(&original, false);

    let decoded = deserialize_row_shared(&bytes, &shared).expect("shared_fn 不匹配时也应成功");

    assert_eq!(decoded.key, 9);
    // 应使用内嵌字段名，而非 shared_fn
    assert!(!Arc::ptr_eq(&decoded.field_names, &shared));
    assert_eq!(&*decoded.field_names, &["a", "b"]);
}

/// V2 字节 + shared_fn → 通过 fast_scan_values_v2 解码
#[test]
fn deserialize_row_shared_v2_with_shared_fn() {
    let shared: Arc<Vec<String>> = Arc::new(vec!["x".to_string(), "y".to_string()]);
    // 用 serialize_row_v2 生成 V2 字节（写侧已升级 V3，V2 仅保留读兼容）
    let original = make_row(33, &["x", "y"], &[CompactValue::I64(33), CompactValue::Null]);
    let bytes = serialize_row_v2(
        &original,
        &["x".to_string(), "y".to_string()],
    );

    let decoded = deserialize_row_shared(&bytes, &shared).expect("V2 + shared_fn 应解码成功");

    assert_eq!(decoded.key, 33);
    assert!(Arc::ptr_eq(&decoded.field_names, &shared));
    match &decoded.values[0] {
        CompactValue::I64(v) => assert_eq!(*v, 33),
        other => panic!("x 应为 I64(33), 实际: {:?}", other),
    }
    assert!(matches!(decoded.values[1], CompactValue::Null));
}

/// 未知格式 → JSON 回退
#[test]
fn deserialize_row_shared_unknown_format_falls_back_to_json() {
    let shared = Arc::new(Vec::new());
    let json = br#"{"key":100}"#;

    let row = deserialize_row_shared(json, &shared).expect("JSON 回退应成功");

    assert_eq!(row.key, 100);
}

// ════════════════════════════════════════════════════════════════════════
// 完整往返一致性（铁律 17 §6 边界：组合场景）
// ════════════════════════════════════════════════════════════════════════

/// 多字段 + 混合类型 + 自描述往返一致
#[test]
fn round_trip_self_describing_preserves_all_field_types() {
    let original = make_row(
        -50,
        &["i", "u", "f", "s", "b", "n"],
        &[
            CompactValue::I64(-50),
            CompactValue::U64(u64::MAX),
            CompactValue::F64(std::f64::consts::E),
            CompactValue::Bool(false),
            CompactValue::Null,
            // SmallStr 用短串触发
            CompactValue::SmallStr(SmallStr::new("hi").unwrap()),
        ],
    );

    let bytes = serialize_row_safe(&original, false);
    let shared = Arc::new(Vec::new()); // 强制使用内嵌字段名

    let decoded = deserialize_row_shared(&bytes, &shared).expect("往返应成功");

    assert_eq!(decoded.key, -50);
    assert_eq!(decoded.field_names, original.field_names);
    assert_eq!(decoded.values.len(), original.values.len());
    // 精确逐字段断言
    assert!(matches!(decoded.values[0], CompactValue::I64(-50)));
    assert!(matches!(decoded.values[1], CompactValue::U64(u64::MAX)));
    match decoded.values[2] {
        CompactValue::F64(v) => assert!((v - std::f64::consts::E).abs() < f64::EPSILON),
        ref other => panic!("f 应为 F64, 实际: {:?}", other),
    }
    assert!(matches!(decoded.values[3], CompactValue::Bool(false)));
    assert!(matches!(decoded.values[4], CompactValue::Null));
    match &decoded.values[5] {
        CompactValue::SmallStr(s) => assert_eq!(s.as_str(), "hi"),
        other => panic!("应为 SmallStr, 实际: {:?}", other),
    }
}

// ════════════════════════════════════════════════════════════════════════
// deserialize_row —— V2 路径在 deserialize_row_with_schema 中（lines 127-128）
// ════════════════════════════════════════════════════════════════════════

/// deserialize_row 接收合法 V2 字节 → 走 deserialize_row_with_schema 的 V2 分支
/// （空 shared_fn 时 fast_scan_values_v2 返回 0 字段行，但 key 正确）
#[test]
fn deserialize_row_v2_bytes_triggers_v2_branch_in_with_schema() {
    // 用 serialize_row_v2 生成合法 V2 字节（写侧主路径已升级 V3，V2 保留读兼容）
    let original = make_row(77, &["x"], &[CompactValue::I64(77)]);
    let bytes = serialize_row_v2(&original, &["x".to_string()]);

    // 通过 deserialize_row（shared_fn 为空）调用 → 命中 V2 分支
    let decoded = deserialize_row(&bytes, "t").expect("V2 路径应解码成功");

    // shared_fn 为空，fast_scan_values_v2 循环 0 次，values 为空
    assert_eq!(decoded.key, 77, "key 应从 V2 头部正确解析");
    assert_eq!(decoded.values.len(), 0, "空 shared_fn 时 values 为空");
}

// ════════════════════════════════════════════════════════════════════════
// deserialize_row_with_graph —— 从 entity_graph 解析 schema（lines 112-119）
// ════════════════════════════════════════════════════════════════════════

/// 提供 entity_graph 时，deserialize_row_with_graph 能从中查询 schema
/// 并正确恢复 V2 格式的字段名
#[test]
fn deserialize_row_with_graph_resolves_schema_from_entity_graph() {
    use pks_db::entity::{EntityDef, FieldDef, FieldType};
    use pks_db::storage::bitcask_backend::serialize::row_codec::deserialize_row_with_graph;

    // 构造 entity_graph，注册 "users" 表的 schema
    let graph = dashmap::DashMap::new();
    let mut def = EntityDef::default();
    def.table_name = "users".to_string();
    def.fields = vec![
        FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            ..Default::default()
        },
        FieldDef {
            name: "active".to_string(),
            field_type: FieldType::Bool,
            ..Default::default()
        },
    ];
    graph.insert("users".to_string(), def);

    // 用相同 schema 序列化一行（V2 格式）
    let original = make_row(
        42,
        &["id", "active"],
        &[CompactValue::I64(42), CompactValue::Bool(true)],
    );
    let bytes = serialize_row(&original, "users");

    // 通过 entity_graph 反序列化，应正确恢复字段名
    let decoded =
        deserialize_row_with_graph(&bytes, "users", &graph).expect("应通过 graph 解码成功");

    assert_eq!(decoded.key, 42);
    // 字段名应来自 entity_graph，而非空
    assert_eq!(&*decoded.field_names, &["id", "active"]);
    assert_eq!(decoded.values.len(), 2);
    assert!(matches!(decoded.values[0], CompactValue::I64(42)));
    assert!(matches!(decoded.values[1], CompactValue::Bool(true)));
}

/// entity_graph 中无对应表 → shared_fn 为空 → V2 字节解码出空字段行
#[test]
fn deserialize_row_with_graph_unknown_table_returns_empty_field_row() {
    use pks_db::storage::bitcask_backend::serialize::row_codec::deserialize_row_with_graph;

    let graph = dashmap::DashMap::new(); // 空 graph

    let original = make_row(5, &["x"], &[CompactValue::I64(5)]);
    let bytes = serialize_row(&original, "ghost_table");

    let decoded = deserialize_row_with_graph(&bytes, "ghost_table", &graph)
        .expect("V2 + 空 shared_fn 仍应返回行");

    assert_eq!(decoded.key, 5);
    assert_eq!(decoded.values.len(), 0, "无 schema 时 V2 解码出 0 字段");
}
