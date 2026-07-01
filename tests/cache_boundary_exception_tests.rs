//! cache 模块边界值与异常值测试（阶段 2 深度加固）
//!
//! 对标源文件：
//! - src/cache/filter_plan.rs
//! - src/cache/fingerprint.rs
//! - src/cache/plan_cache.rs
//! - src/cache/result_cache.rs
//! - src/cache/row_cache.rs
//! - src/cache/ttl_bridge.rs
//!
//! 本文件聚焦边界值与异常值（0/MAX/空/特殊字符/溢出），避免与已有覆盖率/
//! 不变量测试重复 happy-path。全局状态经 Mutex 串行化（铁律 17 测试独立性）。

use pks_db::cache::fingerprint::{fingerprint, pattern_fingerprint};
use pks_db::cache::filter_plan::{FilterOp, FilterPlan, get_filter_plan, prepare_filter};
use pks_db::cache::plan_cache::{CachedQueryPlan, PlanCache};
use pks_db::cache::result_cache;
use pks_db::cache::row_cache;
use pks_db::cache::ttl_bridge::{has_ttl, is_expired, register_ttl};
use pks_db::protocol::DsqpResponse;
use pks_db::storage::pks_backend::{CompactValue, Row};
use rstest::rstest;
use serde_json::{Value, json};
use smallvec::smallvec;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// ============================================================================
// 串行化锁：全局静态缓存（QUERY_CACHE / ROW_CACHE / EXPIRY_MAP 等）无法重置，
// 故所有触及全局状态的用例经此锁串行化，避免并行污染。
// ============================================================================
static GLOBAL_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 全局递增计数器，为每个用例生成唯一标识，隔离全局缓存累积状态。
static UNIQ: AtomicU64 = AtomicU64::new(0);

/// 生成唯一标识（前缀 + 自增序号 + PID，保证跨进程/跨用例唯一）。
fn unique(prefix: &str) -> String {
    let n = UNIQ.fetch_add(1, Ordering::SeqCst);
    format!("bnd_{}_{}_{:x}", prefix, std::process::id(), n)
}

/// 构造最小 Row fixture。
fn make_row(key: i64, val: i64) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["v".into()]),
        values: smallvec![CompactValue::I64(val)],
    }
}

// ============================================================================
// filter_plan.rs 边界
// ============================================================================

/// 键值含 NUL 字节时 prepare_filter 不 panic，且指纹确定性保留。
/// 这覆盖 compute_filter_fingerprint 中 format! 对含 NUL 字符串的 Display 序列化。
#[test]
fn prepare_filter_handles_nul_char_in_keys() {
    // Arrange — 键含 NUL 字节
    let mut filters = HashMap::new();
    filters.insert("key\x00with\x00null".into(), json!("val\x00"));

    // Act
    let id1 = prepare_filter(&filters);
    let id2 = prepare_filter(&filters);

    // Assert — 不 panic，确定性保持
    assert_eq!(id1, id2, "含 NUL 的键指纹应保持确定性");
    assert!(get_filter_plan(&id1).is_some(), "plan 应可命中");

    // Assert — 含 NUL 的内容应出现在指纹中
    assert!(
        id1.contains('\x00'),
        "指纹应保留 NUL 字节，实际: {id1:?}"
    );
}

/// 键值含换行符与制表符时 prepare_filter 不 panic 且确定性保持。
#[test]
fn prepare_filter_handles_newline_and_tab_in_values() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("multiline".into(), json!("line1\nline2\ttab"));

    // Act
    let id = prepare_filter(&filters);
    let plan = get_filter_plan(&id).expect("plan 应命中");

    // Assert — 编译为 Eq，值保留换行符
    assert_eq!(
        plan.filters[0].1,
        FilterOp::Eq(json!("line1\nline2\ttab")),
        "换行/制表符值应完整保留"
    );
}

/// to_filters_map 对所有 FilterOp 变体输出正确的 JSON 值。
/// 参数化覆盖 Eq / Gt / Lt / Range / In 五个分支（铁律 22：>3 处参数化）。
#[rstest]
#[case::eq(FilterOp::Eq(json!(42)), json!(42), "Eq 应原样输出标量值")]
#[case::gt(FilterOp::Gt(json!(10)), json!({"$gte": 10}), "Gt 应输出 $gte 包装")]
#[case::lt(FilterOp::Lt(json!(100)), json!({"$lte": 100}), "Lt 应输出 $lte 包装")]
#[case::range(FilterOp::Range(json!(1), json!(10)), json!({"$gte": 1, "$lte": 10}), "Range 应输出 $gte+$lte 复合")]
#[case::in_list(FilterOp::In(vec![json!("a"), json!("b")]), json!(["a", "b"]), "In 应输出 Array")]
fn to_filters_map_outputs_correct_json_for_all_variants(
    #[case] case: FilterOp,
    #[case] expected: Value,
    #[case] msg: &str,
) {
    // Arrange
    let plan = FilterPlan {
        filters: vec![("field".into(), case)],
        fingerprint: "test_fp".into(),
    };

    // Act
    let map = plan.to_filters_map();

    // Assert
    assert_eq!(map.get("field"), Some(&expected), "{msg}");
}

// ============================================================================
// fingerprint.rs 边界
// ============================================================================

/// fingerprint 对 null / 空 Object / 空 Array / 标量值均不 panic 且返回 64 位 hex。
#[rstest]
#[case::null(json!(Value::Null))]
#[case::empty_object(json!({}))]
#[case::empty_array(json!([]))]
#[case::scalar_string(json!("hello"))]
#[case::empty_string(json!(""))]
fn fingerprint_handles_special_values_without_panic(#[case] value: Value) {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("k".into(), value);

    // Act
    let fp = fingerprint("select", "tbl", &filters, &HashMap::new());

    // Assert — 64 位 hex（SHA-256）
    assert_eq!(fp.len(), 64, "指纹应为 64 字符 hex");
    assert!(
        fp.chars().all(|c| c.is_ascii_hexdigit()),
        "指纹应仅含 hex 字符"
    );
}

/// pattern_fingerprint 对相同类型不同值产生相同模式指纹（整数/浮点/负数/0/极大数）。
/// 这覆盖 strip_values_to_hash 对 Number 的 $num 分支。
#[rstest]
#[case::int_pos(42.0)]
#[case::int_neg(-99.0)]
#[case::zero(0.0)]
#[case::float_pi(3.14)]
#[case::max_u64(i64::MAX as f64)]
fn pattern_fingerprint_number_variants_share_pattern(#[case] value: f64) {
    // Arrange
    let mut f1 = HashMap::new();
    f1.insert("n".into(), json!(value));
    let mut f2 = HashMap::new();
    f2.insert("n".into(), json!(value + 1.0)); // 不同值，相同类型

    // Act
    let fp1 = pattern_fingerprint("select", "tbl", &f1, &HashMap::new());
    let fp2 = pattern_fingerprint("select", "tbl", &f2, &HashMap::new());

    // Assert — 都是 Number，模式指纹应相同
    assert_eq!(
        fp1, fp2,
        "Number 类型不同值应产生相同模式指纹（$num 哈希）"
    );
}

/// pattern_fingerprint 对 Bool true/false 产生相同模式指纹（$bool 分支）。
#[test]
fn pattern_fingerprint_bool_true_false_share_pattern() {
    // Arrange
    let mut f_true = HashMap::new();
    f_true.insert("flag".into(), json!(true));
    let mut f_false = HashMap::new();
    f_false.insert("flag".into(), json!(false));

    // Act
    let fp_t = pattern_fingerprint("select", "tbl", &f_true, &HashMap::new());
    let fp_f = pattern_fingerprint("select", "tbl", &f_false, &HashMap::new());

    // Assert — 都是 Bool，模式指纹应相同
    assert_eq!(fp_t, fp_f, "bool true/false 应产生相同 $bool 模式指纹");
}

/// pattern_fingerprint 对不同 JSON 类型产生不同模式指纹（null vs num vs bool vs str）。
#[test]
fn pattern_fingerprint_distinguishes_json_types() {
    // Arrange — 四种不同类型
    let mk = |v: Value| {
        let mut m = HashMap::new();
        m.insert("k".into(), v);
        pattern_fingerprint("select", "tbl", &m, &HashMap::new())
    };

    // Act
    let fp_null = mk(json!(null));
    let fp_num = mk(json!(42));
    let fp_bool = mk(json!(true));
    let fp_str = mk(json!("s"));

    // Assert — 互不相同
    assert_ne!(fp_null, fp_num, "null vs num 模式应不同");
    assert_ne!(fp_num, fp_bool, "num vs bool 模式应不同");
    assert_ne!(fp_bool, fp_str, "bool vs str 模式应不同");
    assert_ne!(fp_null, fp_str, "null vs str 模式应不同");
}

/// pattern_fingerprint 对全 $ 前缀对象递归 strip 值，不同值同结构产生相同指纹。
#[test]
fn pattern_fingerprint_all_dollar_prefix_recursively_strips() {
    // Arrange — 全 $ 前缀嵌套
    let mut f1 = HashMap::new();
    f1.insert("age".into(), json!({"$gte": 18, "$lte": 65}));
    let mut f2 = HashMap::new();
    f2.insert("age".into(), json!({"$gte": 100, "$lte": 200}));

    // Act
    let fp1 = pattern_fingerprint("select", "tbl", &f1, &HashMap::new());
    let fp2 = pattern_fingerprint("select", "tbl", &f2, &HashMap::new());

    // Assert — $gte/$lte 值被 strip，结构相同 → 相同模式指纹
    assert_eq!(
        fp1, fp2,
        "全 $ 前缀不同值应产生相同模式指纹（递归 strip）"
    );
}

/// pattern_fingerprint 对无 $ 前缀字段（标量值）用 $eq 哈希。
#[test]
fn pattern_fingerprint_no_dollar_prefix_uses_eq_hash() {
    // Arrange — 无 $ 前缀字段，标量值
    let mut f1 = HashMap::new();
    f1.insert("name".into(), json!("Alice"));
    let mut f2 = HashMap::new();
    f2.insert("name".into(), json!("Bob"));

    // Act
    let fp1 = pattern_fingerprint("select", "tbl", &f1, &HashMap::new());
    let fp2 = pattern_fingerprint("select", "tbl", &f2, &HashMap::new());

    // Assert — 非 $ 前缀 + 非对象值 → $eq 哈希，不同值同模式
    assert_eq!(
        fp1, fp2,
        "无 $ 前缀标量值应产生相同模式指纹（$eq 哈希）"
    );
}

// ============================================================================
// plan_cache.rs 边界
// ============================================================================

/// 构造最小 CachedQueryPlan fixture。
fn make_plan(tag: &str) -> CachedQueryPlan {
    CachedQueryPlan {
        join_paths: HashMap::new(),
        involved_tables: vec![tag.into()],
        is_join: false,
        is_pk_equality: false,
        pk_value: None,
    }
}

/// 空缓存实例 get_plan 返回 None。
#[test]
fn plan_cache_empty_instance_get_returns_none() {
    // Arrange — 全新实例
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(64);

    // Act + Assert
    assert!(
        cache.get_plan("never_inserted").is_none(),
        "空缓存 get 应返回 None"
    );
    assert!(cache.is_empty(), "空缓存 is_empty 应为 true");
}

/// 容量为 1 的缓存插入 2 个 key 后不 panic，且至少一个 key 仍可命中。
/// 这覆盖 moka 在 max_capacity=1 时的淘汰行为（不 panic，容量受限）。
#[test]
fn plan_cache_capacity_one_handles_overflow_without_panic() {
    // Arrange
    let cache = PlanCache::new(1);

    // Act — 插入两个不同 key
    cache.insert_plan("k1".into(), make_plan("t1"));
    cache.insert_plan("k2".into(), make_plan("t2"));

    // Assert — 不 panic；至少 k2 可命中（刚插入的）
    assert!(
        cache.get_plan("k2").is_some(),
        "刚插入的 k2 应命中（即使容量=1）"
    );
}

/// clear 后所有 key 返回 None（实例方法 clear）。
#[test]
fn plan_cache_instance_clear_evicts_all() {
    // Arrange
    let cache = PlanCache::new(64);
    cache.insert_plan("clear_a".into(), make_plan("ta"));
    cache.insert_plan("clear_b".into(), make_plan("tb"));
    assert!(cache.get_plan("clear_a").is_some());

    // Act
    cache.clear();

    // Assert
    assert!(
        cache.get_plan("clear_a").is_none(),
        "clear 后 clear_a 应失效"
    );
    assert!(
        cache.get_plan("clear_b").is_none(),
        "clear 后 clear_b 应失效"
    );
}

/// 重复 put 同一 key 覆盖旧值（实例级隔离验证）。
#[test]
fn plan_cache_duplicate_put_overwrites_value() {
    // Arrange
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(16);
    cache.insert_plan("dup".into(), make_plan("v1"));

    // Act — 覆盖
    cache.insert_plan("dup".into(), make_plan("v2"));

    // Assert
    let got = cache.get_plan("dup").expect("dup 应命中");
    assert_eq!(
        got.involved_tables,
        vec!["v2"],
        "重复 put 应覆盖为最新值"
    );
}

// ============================================================================
// result_cache.rs 边界
// ============================================================================

/// 空字符串作为指纹 key 时 put/get 正常工作。
#[test]
fn result_cache_empty_string_key_roundtrip() {
    let _g = GLOBAL_GUARD.lock();

    // Arrange — 唯一表名，避免全局污染
    let table = unique("empty_key");
    result_cache::clear();

    // Act — 空 key put
    let response = DsqpResponse::ok("select", &table, vec![], None);
    let arc = result_cache::put(String::new(), response, None, &table);

    // Assert — 空 key 可 get
    assert_eq!(arc.table, table);
    assert!(
        result_cache::get("").is_some(),
        "空字符串 key 应可命中"
    );

    result_cache::clear();
}

/// 超大 key（64KB 字符串）时 put/get 正常工作，不 panic。
#[test]
fn result_cache_huge_key_roundtrip() {
    let _g = GLOBAL_GUARD.lock();

    // Arrange — 64KB key
    let table = unique("huge_key");
    let huge_key = "x".repeat(64 * 1024);
    result_cache::clear();

    // Act
    let response = DsqpResponse::ok("select", &table, vec![], None);
    result_cache::put(huge_key.clone(), response, None, &table);

    // Assert
    assert!(
        result_cache::get(&huge_key).is_some(),
        "64KB key 应可命中"
    );

    result_cache::clear();
}

/// invalidate_table 对不存在的表是 no-op，不 panic 且不影响其他表。
#[test]
fn result_cache_invalidate_nonexistent_table_is_noop() {
    let _g = GLOBAL_GUARD.lock();

    // Arrange — 插入表 A 的数据
    let table_a = unique("inv_exist");
    let table_ghost = unique("inv_ghost");
    let fp_a = fingerprint("select", &table_a, &HashMap::new(), &HashMap::new());
    result_cache::clear();
    result_cache::put(
        fp_a.clone(),
        DsqpResponse::ok("select", &table_a, vec![], None),
        None,
        &table_a,
    );

    // Act — 失效不存在的表
    result_cache::invalidate_table(&table_ghost);

    // Assert — 表 A 数据不受影响
    assert!(
        result_cache::get(&fp_a).is_some(),
        "失效不存在的表不应影响已存在的表 A"
    );

    result_cache::clear();
}

/// clear 后所有 key 返回 None。
#[test]
fn result_cache_clear_evicts_all_entries() {
    let _g = GLOBAL_GUARD.lock();

    // Arrange
    let table = unique("clr");
    let fp = fingerprint("select", &table, &HashMap::new(), &HashMap::new());
    result_cache::put(
        fp.clone(),
        DsqpResponse::ok("select", &table, vec![], None),
        None,
        &table,
    );
    assert!(result_cache::get(&fp).is_some(), "前置：应命中");

    // Act
    result_cache::clear();

    // Assert
    assert!(
        result_cache::get(&fp).is_none(),
        "clear 后应返回 None"
    );
}

// ============================================================================
// row_cache.rs 边界
// ============================================================================

/// invalidate_row 对不存在的 row 是 no-op，不 panic。
#[test]
fn row_cache_invalidate_nonexistent_row_is_noop() {
    let _g = GLOBAL_GUARD.lock();

    // Arrange — 无 put 直接 invalidate
    let table = unique("row_ghost");

    // Act + Assert — 不 panic
    row_cache::invalidate_row(&table, 42);
    row_cache::invalidate_row(&table, i64::MAX);
    row_cache::invalidate_row(&table, i64::MIN);
    assert!(
        row_cache::get_row(&table, 42).is_none(),
        "未 put 的 row get 应返回 None"
    );

    row_cache::clear_row_cache();
}

/// get_row 对 i64 边界 key（MIN/MAX/0/-1）正确返回未命中或命中。
#[test]
fn row_cache_boundary_row_ids() {
    let _g = GLOBAL_GUARD.lock();
    row_cache::clear_row_cache();

    // Arrange — 边界 key
    let table = unique("row_bnd");
    row_cache::put_row(&table, i64::MIN, make_row(i64::MIN, -1));
    row_cache::put_row(&table, i64::MAX, make_row(i64::MAX, 1));
    row_cache::put_row(&table, 0, make_row(0, 0));

    // Act + Assert
    let r_min = row_cache::get_row(&table, i64::MIN).expect("MIN 应命中");
    assert_eq!(r_min.key, i64::MIN);

    let r_max = row_cache::get_row(&table, i64::MAX).expect("MAX 应命中");
    assert_eq!(r_max.key, i64::MAX);

    let r_zero = row_cache::get_row(&table, 0).expect("0 应命中");
    assert_eq!(r_zero.key, 0);

    assert!(
        row_cache::get_row(&table, -1).is_none(),
        "-1 未 put 应返回 None"
    );

    row_cache::clear_row_cache();
}

/// invalidate_table_rows 后 clear_row_cache 端到端清空（幂等）。
#[test]
fn row_cache_clear_after_invalidate_is_idempotent() {
    let _g = GLOBAL_GUARD.lock();
    row_cache::clear_row_cache();

    // Arrange
    let table = unique("row_idem");
    row_cache::put_row(&table, 1, make_row(1, 100));

    // Act — invalidate + 多次 clear（幂等）
    row_cache::invalidate_table_rows(&table);
    row_cache::clear_row_cache();
    row_cache::clear_row_cache();

    // Assert — 不 panic，缓存为空
    assert_eq!(
        row_cache::row_cache_stats().entries,
        0,
        "多次 clear 后 entries 应为 0"
    );
    assert!(
        row_cache::get_row(&table, 1).is_none(),
        "clear 后 row 应失效"
    );
}

// ============================================================================
// ttl_bridge.rs 边界
// ============================================================================

/// TTL = u64::MAX 不 panic（内部 checked_add 回退 100 年），且 has_ttl 返回 true。
#[test]
fn ttl_bridge_max_ttl_does_not_panic() {
    // Arrange
    let table = unique("ttl_max");
    let key = 1;

    // Act — u64::MAX
    register_ttl(&table, key, u64::MAX);

    // Assert — 注册成功，未过期
    assert!(
        has_ttl(&table, key),
        "u64::MAX TTL 应成功注册，has_ttl 返回 true"
    );
    assert!(
        !is_expired(&table, key),
        "u64::MAX TTL（回退 100 年）不应过期"
    );
}

/// TTL = 1 秒 + 等待 1100ms 后 is_expired 返回 true（真实过期边界）。
/// 这是 ttl_bridge 转发 is_expired 的端到端边界验证。
#[test]
fn ttl_bridge_one_second_expires_after_wait() {
    // Arrange
    let table = unique("ttl_1s");
    let key = 7;
    register_ttl(&table, key, 1);

    // Act — 等待过期（1s TTL + 100ms 余量）
    std::thread::sleep(std::time::Duration::from_millis(1100));

    // Assert — 已过期
    assert!(
        is_expired(&table, key),
        "1s TTL 经 1100ms 后应已过期"
    );
    assert!(
        has_ttl(&table, key),
        "过期后注册记录仍在，has_ttl 仍 true"
    );
}

/// TTL = 0 不注册（register 内部短路），has_ttl 保持 false。
#[test]
fn ttl_bridge_zero_ttl_is_noop() {
    // Arrange
    let table = unique("ttl_zero");
    let key = 9;

    // Act
    register_ttl(&table, key, 0);

    // Assert
    assert!(
        !has_ttl(&table, key),
        "ttl_secs=0 不应注册"
    );
    assert!(
        !is_expired(&table, key),
        "未注册的 key is_expired 应 false"
    );
}
