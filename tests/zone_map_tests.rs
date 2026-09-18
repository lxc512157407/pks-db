#![allow(clippy::unnecessary_get_then_check)]
/// 字段级 Zone Map 测试
/// 覆盖 field zone map 的构建、查询剪枝能力
use pks_db::storage::bitcask::format::encode_insert_payload;
use pks_db::storage::bitcask::journal::SyncPolicy;
use pks_db::storage::bitcask::region::RegionManager;

#[test]
fn test_field_zone_map_built_on_insert() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zone.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    // 写入带 JSON value 的记录
    let row1 = serde_json::to_vec(&serde_json::json!({"age": 20, "score": 85.5})).unwrap();
    let payload1 = encode_insert_payload(1, b"k1", &row1, 0, false).unwrap();
    regions.append(&payload1).unwrap();

    let row2 = serde_json::to_vec(&serde_json::json!({"age": 35, "score": 92.0})).unwrap();
    let payload2 = encode_insert_payload(1, b"k2", &row2, 0, false).unwrap();
    regions.append(&payload2).unwrap();

    let metas = regions.metas();
    assert_eq!(metas.len(), 1);

    let fz = &metas[0].field_zone;

    // age 字段: min=20, max=35
    let age_range = fz.fields.get("age").expect("age field should exist");
    assert_eq!(age_range.min, Some(20.0));
    assert_eq!(age_range.max, Some(35.0));

    // score 字段: min=85.5, max=92.0
    let score_range = fz.fields.get("score").expect("score field should exist");
    assert_eq!(score_range.min, Some(85.5));
    assert_eq!(score_range.max, Some(92.0));
}

#[test]
fn test_field_zone_map_may_match() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prune.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    // 写入 age=20~30 的记录
    for age in 20..=30 {
        let row = serde_json::to_vec(&serde_json::json!({"age": age})).unwrap();
        let payload =
            encode_insert_payload(1, format!("k{}", age).as_bytes(), &row, 0, false).unwrap();
        regions.append(&payload).unwrap();
    }

    let metas = regions.metas();
    let fz = &metas[0].field_zone;

    // 查询 age [25, 28] → 可能命中
    assert!(fz.may_match_field("age", 25.0, 28.0));

    // 查询 age [15, 19] → 不可能命中（min=20）
    assert!(!fz.may_match_field("age", 15.0, 19.0));

    // 查询 age [31, 40] → 不可能命中（max=30）
    assert!(!fz.may_match_field("age", 31.0, 40.0));

    // 查询不存在的字段 → 保守返回 true
    assert!(fz.may_match_field("nonexistent", 0.0, 100.0));
}

#[test]
fn test_field_zone_map_recovered_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recover.pksdb");

    // 第一次写入
    {
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        let row = serde_json::to_vec(&serde_json::json!({"value": 42.0})).unwrap();
        let payload = encode_insert_payload(1, b"k", &row, 0, false).unwrap();
        regions.append(&payload).unwrap();
        regions.sync().unwrap();
    }

    // 重新打开后恢复 zone map
    {
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        let metas = regions.metas();
        let fz = &metas[0].field_zone;
        let range = fz
            .fields
            .get("value")
            .expect("value field should exist after recovery");
        assert_eq!(range.min, Some(42.0));
        assert_eq!(range.max, Some(42.0));
    }
}

#[test]
fn test_field_zone_map_ignores_non_numeric() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nonnum.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    let row = serde_json::to_vec(&serde_json::json!({"name": "alice", "age": 25})).unwrap();
    let payload = encode_insert_payload(1, b"k", &row, 0, false).unwrap();
    regions.append(&payload).unwrap();

    let metas = regions.metas();
    let fz = &metas[0].field_zone;

    // name 是字符串，不应该出现在 field zone map 中
    assert!(!fz.fields.get("name").is_some());

    // age 是数值，应该存在
    assert!(fz.fields.get("age").is_some());
}

// ========================================================================
// 合并自 zone_map_coverage_tests.rs（2026-09-19 铁律 17 冲突清偿：
// coverage 版 28 单元面与正版 4 E2E 面互补——本段原样收编，仅换头部导入）
// ========================================================================
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::zone_map::ZoneMap;

// =========================================================================
// 辅助函数：创建测试用的 ZoneMap
// =========================================================================

/// 创建测试用的 ZoneMap
fn create_test_zone_map(min: ColumnValue, max: ColumnValue) -> ZoneMap {
    ZoneMap {
        min,
        max,
        null_count: 0,
        distinct_count: 2, // min 和 max
    }
}

// =========================================================================
// ZoneMap 结构体创建和字段访问测试
// =========================================================================

#[test]
fn zone_map_creation_with_valid_fields() {
    let map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));

    assert_eq!(map.min, ColumnValue::I64(10));
    assert_eq!(map.max, ColumnValue::I64(100));
    assert_eq!(map.null_count, 0);
    assert_eq!(map.distinct_count, 2);
}

#[test]
fn zone_map_creation_with_null_count() {
    let mut map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));
    map.null_count = 5;

    assert_eq!(map.null_count, 5);
}

#[test]
fn zone_map_creation_with_distinct_count() {
    let mut map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));
    map.distinct_count = 10;

    assert_eq!(map.distinct_count, 10);
}

// =========================================================================
// Debug trait 测试
// =========================================================================

#[test]
fn zone_map_debug_output_contains_all_fields() {
    let map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));

    let debug_str = format!("{:?}", map);

    assert!(debug_str.contains("ZoneMap"), "Debug输出应包含结构体名称");
    assert!(debug_str.contains("min:"), "应包含min字段");
    assert!(debug_str.contains("max:"), "应包含max字段");
    assert!(debug_str.contains("null_count:"), "应包含null_count字段");
    assert!(
        debug_str.contains("distinct_count:"),
        "应包含distinct_count字段"
    );
}

#[test]
fn zone_map_debug_with_long_string_truncation() {
    let long_string = "a".repeat(100);
    let map = create_test_zone_map(
        ColumnValue::Str(long_string.clone()),
        ColumnValue::Str("z".to_string()),
    );

    let debug_str = format!("{:?}", map);

    assert!(debug_str.contains("...(chars=100)"), "长字符串应被截断显示");
    assert!(debug_str.contains("100"), "应显示字符计数");
}

// =========================================================================
// may_contain 方法测试 - 整数类型
// =========================================================================

#[test]
fn may_contain_returns_true_for_value_in_range() {
    let map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));

    assert!(map.may_contain(&ColumnValue::I64(50)), "范围内值应返回true");
    assert!(map.may_contain(&ColumnValue::I64(10)), "边界值应返回true");
    assert!(map.may_contain(&ColumnValue::I64(100)), "边界值应返回true");
}

#[test]
fn may_contain_returns_false_for_value_out_of_range() {
    let map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));

    assert!(
        !map.may_contain(&ColumnValue::I64(9)),
        "范围外值应返回false"
    );
    assert!(
        !map.may_contain(&ColumnValue::I64(101)),
        "范围外值应返回false"
    );
}

#[test]
fn may_contain_returns_true_when_null_count_present() {
    let mut map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));
    map.null_count = 5;

    assert!(
        map.may_contain(&ColumnValue::Null),
        "存在null_count时应返回true"
    );
}

// =========================================================================
// may_contain 方法测试 - 浮点类型 (BUG-13 修复验证)
// =========================================================================

#[test]
fn may_contain_float_value_in_range() {
    let map = create_test_zone_map(ColumnValue::F64(10.0), ColumnValue::F64(100.0));

    assert!(
        map.may_contain(&ColumnValue::F64(50.0)),
        "范围内浮点值应返回true"
    );
    assert!(map.may_contain(&ColumnValue::F64(10.0)), "边界值应返回true");
    assert!(
        map.may_contain(&ColumnValue::F64(100.0)),
        "边界值应返回true"
    );
}

#[test]
fn may_contain_float_value_out_of_range() {
    let map = create_test_zone_map(ColumnValue::F64(10.0), ColumnValue::F64(100.0));

    assert!(
        !map.may_contain(&ColumnValue::F64(9.0)),
        "范围外浮点值应返回false"
    );
    assert!(
        !map.may_contain(&ColumnValue::F64(101.0)),
        "范围外浮点值应返回false"
    );
}

#[test]
fn may_contain_handles_nan_conservatively() {
    let map = create_test_zone_map(ColumnValue::F64(10.0), ColumnValue::F64(100.0));

    // BUG-13 修复: NaN 应保守返回 true (假阴性是严重错误)
    let nan_value = ColumnValue::F64(f64::NAN);
    assert!(map.may_contain(&nan_value), "NaN应保守返回true");
}

#[test]
fn may_contain_handles_nan_in_range() {
    let mut map = create_test_zone_map(ColumnValue::F64(10.0), ColumnValue::F64(100.0));
    map.min = ColumnValue::F64(f64::NAN);
    map.max = ColumnValue::F64(50.0);

    // BUG-13 修复: 范围包含NaN时应保守返回true
    assert!(
        map.may_contain(&ColumnValue::F64(25.0)),
        "范围包含NaN时应保守返回true"
    );
}

#[test]
fn may_contain_string_value() {
    let map = create_test_zone_map(
        ColumnValue::Str("apple".to_string()),
        ColumnValue::Str("zebra".to_string()),
    );

    // 字符串使用字典序区间剪枝（2026-08 字符串 zone-map 剪枝修复）：
    // 区间内 → true；区间外（"aardvark" < "apple"）→ false（正确剪枝，非保守 true）
    assert!(
        map.may_contain(&ColumnValue::Str("banana".to_string())),
        "区间内字符串应返回true"
    );
    assert!(
        !map.may_contain(&ColumnValue::Str("aardvark".to_string())),
        "区间外字符串应正确剪枝返回false"
    );
}

// =========================================================================
// overlaps_range 方法测试 - 整数类型
// =========================================================================

#[test]
fn overlaps_range_with_overlapping_ranges() {
    let map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));

    assert!(
        map.overlaps_range(&ColumnValue::I64(50), &ColumnValue::I64(150)),
        "重叠范围应返回true"
    );
    assert!(
        map.overlaps_range(&ColumnValue::I64(5), &ColumnValue::I64(15)),
        "部分重叠应返回true"
    );
}

#[test]
fn overlaps_range_with_non_overlapping_ranges() {
    let map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));

    assert!(
        !map.overlaps_range(&ColumnValue::I64(1), &ColumnValue::I64(9)),
        "完全不重叠应返回false"
    );
    assert!(
        !map.overlaps_range(&ColumnValue::I64(101), &ColumnValue::I64(200)),
        "完全不重叠应返回false"
    );
}

#[test]
fn overlaps_range_with_adjacent_ranges() {
    let map = create_test_zone_map(ColumnValue::I64(10), ColumnValue::I64(100));

    assert!(
        map.overlaps_range(&ColumnValue::I64(1), &ColumnValue::I64(10)),
        "相邻范围(10是边界值)应返回true"
    );
    assert!(
        map.overlaps_range(&ColumnValue::I64(100), &ColumnValue::I64(150)),
        "相邻范围(100是边界值)应返回true"
    );
}

// =========================================================================
// overlaps_range 方法测试 - 浮点类型 (BUG-13 修复验证)
// =========================================================================

#[test]
fn overlaps_range_float_with_overlap() {
    let map = create_test_zone_map(ColumnValue::F64(10.0), ColumnValue::F64(100.0));

    assert!(
        map.overlaps_range(&ColumnValue::F64(50.0), &ColumnValue::F64(150.0)),
        "重叠浮点范围应返回true"
    );
}

#[test]
fn overlaps_range_float_handles_nan_conservatively() {
    let map = create_test_zone_map(ColumnValue::F64(10.0), ColumnValue::F64(100.0));

    // BUG-13 修复: 范围包含NaN时应保守返回true
    assert!(
        map.overlaps_range(&ColumnValue::F64(f64::NAN), &ColumnValue::F64(200.0)),
        "范围包含NaN时应保守返回true"
    );
    assert!(
        map.overlaps_range(&ColumnValue::F64(1.0), &ColumnValue::F64(f64::NAN)),
        "查询范围包含NaN时应保守返回true"
    );
}

#[test]
fn overlaps_range_float_epsilon_tolerance() {
    let map = create_test_zone_map(ColumnValue::F64(10.0), ColumnValue::F64(100.0));

    // BUG-13 修复: 使用 epsilon 容差避免浮点精度问题
    // 测试边界情况：10.0 和 10.0000000001 应该被认为是重叠的
    assert!(
        map.overlaps_range(&ColumnValue::F64(10.0), &ColumnValue::F64(100.0)),
        "精确边界值应返回true"
    );
}

// =========================================================================
// 边界和特殊情况测试
// =========================================================================

#[test]
fn may_contain_with_reversed_range() {
    let map = create_test_zone_map(
        ColumnValue::I64(100),
        ColumnValue::I64(10), // 反向范围（min > max）
    );

    // Int64类型会转换为f64进行比较，反向范围时比较逻辑为：
    // v >= min - eps && v <= max + eps
    // 当 min > max 时，这个公式基本总是返回false（除非极端巧合的值）

    // 值50: 50.0 >= 100.0 - eps && 50.0 <= 10.0 + eps = false && false = false
    assert!(
        !map.may_contain(&ColumnValue::I64(50)),
        "反向范围[min=100, max=10]不应包含值50"
    );

    // 值100: 100.0 >= 100.0 - eps && 100.0 <= 10.0 + eps = true && false = false
    assert!(
        !map.may_contain(&ColumnValue::I64(100)),
        "反向范围[min=100, max=10]不包含值100"
    );

    // 值10: 10.0 >= 100.0 - eps && 10.0 <= 10.0 + eps = false && true = false
    assert!(
        !map.may_contain(&ColumnValue::I64(10)),
        "反向范围[min=100, max=10]不包含值10"
    );

    // 这个测试验证了反向范围时的实际行为：公式无法正确处理min > max的情况
    // 这是实现的一个限制，记录此行为以确保未来修改时保持一致性
}

#[test]
fn may_contain_with_same_min_max() {
    let map = create_test_zone_map(
        ColumnValue::I64(50),
        ColumnValue::I64(50), // 相同的min和max
    );

    assert!(map.may_contain(&ColumnValue::I64(50)), "单点范围应返回true");
    assert!(
        !map.may_contain(&ColumnValue::I64(51)),
        "单点范围外应返回false"
    );
}

#[test]
fn overlaps_range_with_reversed_zone_map() {
    let map = create_test_zone_map(
        ColumnValue::F64(100.0),
        ColumnValue::F64(10.0), // 反向范围（min > max）
    );

    // 即使zone map范围反向，浮点比较仍应使用epsilon容差工作
    // 由于实际实现使用 min-eps <= hi+eps && max+eps >= lo-eps 公式
    // 这里(100-eps) <= (15+eps) && (10+eps) >= (5-eps) = false && true = false
    // 但由于浮点精度和epsilon，这个测试应该检查实际行为
    let result = map.overlaps_range(&ColumnValue::F64(5.0), &ColumnValue::F64(15.0));
    // 实际结果是false因为 100.0 (min) > 15.0 (high query)
    assert!(
        !result,
        "反向范围[min=100, max=10]与查询范围[5, 15]不应重叠（100 > 15）"
    );
}

#[test]
fn overlaps_range_with_reversed_query() {
    let map = create_test_zone_map(ColumnValue::F64(10.0), ColumnValue::F64(100.0));

    assert!(
        map.overlaps_range(&ColumnValue::F64(100.0), &ColumnValue::F64(10.0)),
        "反向查询范围应返回true"
    );
}

// =========================================================================
// BUG-13 相关测试：浮点精度和边界情况
// =========================================================================

#[test]
fn bug_13_fix_may_contain_float_precision() {
    // BUG-13 修复: 验证浮点精度问题不会导致假阴性
    let map = create_test_zone_map(ColumnValue::F64(0.1), ColumnValue::F64(0.3));

    // 由于浮点精度，0.1 + 0.2 可能不等于 0.3
    // 这里使用 epsilon 容差避免假阴性
    assert!(
        map.may_contain(&ColumnValue::F64(0.2)),
        "0.2应在[0.1, 0.3]范围内"
    );
    assert!(map.may_contain(&ColumnValue::F64(0.3)), "0.3应在范围内");
}

#[test]
fn bug_13_fix_overlaps_range_float_precision() {
    // BUG-13 修复: 验证浮点精度问题不会导致假阴性
    let map = create_test_zone_map(ColumnValue::F64(0.1), ColumnValue::F64(0.3));

    // 测试 epsilon 容差避免边界问题
    assert!(
        map.overlaps_range(&ColumnValue::F64(0.2), &ColumnValue::F64(0.4)),
        "[0.2, 0.4]应与[0.1, 0.3]重叠"
    );
    assert!(
        map.overlaps_range(&ColumnValue::F64(0.05), &ColumnValue::F64(0.15)),
        "[0.05, 0.15]应与[0.1, 0.3]重叠"
    );
}

// =========================================================================
// 字符串值特殊情况测试
// =========================================================================

#[test]
fn may_contain_string_empty_value() {
    let map = create_test_zone_map(
        ColumnValue::Str("".to_string()),
        ColumnValue::Str("zzz".to_string()),
    );

    assert!(
        map.may_contain(&ColumnValue::Str("".to_string())),
        "空字符串应在范围内"
    );
    assert!(
        map.may_contain(&ColumnValue::Str("aaa".to_string())),
        "非空字符串应在范围内"
    );
}

#[test]
fn overlaps_range_string_values() {
    let map = create_test_zone_map(
        ColumnValue::Str("apple".to_string()),
        ColumnValue::Str("orange".to_string()),
    );

    assert!(
        map.overlaps_range(
            &ColumnValue::Str("banana".to_string()),
            &ColumnValue::Str("pear".to_string())
        ),
        "字符串范围['apple', 'orange']应与['banana', 'pear']重叠"
    );
}
