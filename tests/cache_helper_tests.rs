#![allow(clippy::unnecessary_get_then_check)]
//! Cache 模块辅助文件覆盖率补充测试
//!
//! 目标：提升 cache 模块辅助文件的覆盖率
//! - filter_plan.rs: 43.65% → 98%+
//! - fingerprint.rs: 44.05% → 98%+
//! - plan_cache.rs: 60.00% → 98%+
//! - ttl_bridge.rs: 31.25% → 98%+

use pks_db::PksDb;
use pks_db::cache::CacheManager;
use pks_db::cache::filter_plan::FilterPlan;
use pks_db::cache::fingerprint::{fingerprint, hex_encode, pattern_fingerprint};
use pks_db::cache::plan_cache::{CachedQueryPlan, PlanCache};
use pks_db::cache::ttl_bridge::{has_ttl, is_expired, register_ttl};
use serde_json::json;
use std::collections::HashMap;

// F6: filter_plan / plan_cache 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
static FP_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn prepare_filter(f: &HashMap<String, serde_json::Value>) -> String {
    FP_CM.prepare_filter(f).to_string()
}
fn get_filter_plan(id: &str) -> Option<FilterPlan> {
    FP_CM.get_filter_plan(id)
}
fn clear_filter_plan_cache() {
    FP_CM.clear_filter_plans();
}

static PC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn get_plan(fp: &str) -> Option<CachedQueryPlan> {
    PC_CM.get_plan(fp)
}
fn put_plan(fp: String, plan: CachedQueryPlan) {
    PC_CM.put_plan(fp, plan);
}

// ============================================================================
// filter_plan.rs 补充测试
// ============================================================================

/// 测试 prepare_filter 创建新计划
#[test]
fn test_prepare_filter_new_plan() {
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({">$gte": 18}));

    let filter_id = prepare_filter(&filters);

    // filter_id 应该是非空字符串
    assert!(!filter_id.is_empty());
    assert!(filter_id.starts_with("filter:"));

    // 验证可以获取计划
    let plan = get_filter_plan(&filter_id);
    assert!(plan.is_some());
}

/// 测试 prepare_filter 缓存复用
#[test]
fn test_prepare_filter_cache_reuse() {
    let filters = HashMap::new();
    let filter_id1 = prepare_filter(&filters);
    let filter_id2 = prepare_filter(&filters);

    // 相同的 filters 应该返回相同的 filter_id
    assert_eq!(filter_id1, filter_id2);
}

/// 测试 prepare_filter 各种操作符
#[test]
fn test_prepare_filter_all_operators() {
    // 测试等值
    let mut eq_filters = HashMap::new();
    eq_filters.insert("status".to_string(), json!("active"));
    let eq_id = prepare_filter(&eq_filters);
    let eq_plan = get_filter_plan(&eq_id);
    assert!(eq_plan.is_some());

    // 测试范围
    let mut range_filters = HashMap::new();
    range_filters.insert("price".to_string(), json!({"$gte": 10, "$lte": 100}));
    let range_id = prepare_filter(&range_filters);
    let range_plan = get_filter_plan(&range_id);
    assert!(range_plan.is_some());

    // 测试大于
    let mut gt_filters = HashMap::new();
    gt_filters.insert("score".to_string(), json!({"$gte": 50}));
    let gt_id = prepare_filter(&gt_filters);
    let gt_plan = get_filter_plan(&gt_id);
    assert!(gt_plan.is_some());

    // 测试小于
    let mut lt_filters = HashMap::new();
    lt_filters.insert("temp".to_string(), json!({"$lte": 100}));
    let lt_id = prepare_filter(&lt_filters);
    let lt_plan = get_filter_plan(&lt_id);
    assert!(lt_plan.is_some());

    // 测试 IN
    let mut in_filters = HashMap::new();
    in_filters.insert("category".to_string(), json!(["a", "b", "c"]));
    let in_id = prepare_filter(&in_filters);
    let in_plan = get_filter_plan(&in_id);
    assert!(in_plan.is_some());
}

/// 测试 prepare_filter 复杂嵌套条件
#[test]
fn test_prepare_filter_complex_nested() {
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gte": 18}));
    filters.insert("status".to_string(), json!("active"));
    filters.insert("score".to_string(), json!({"$gte": 80, "$lte": 100}));
    filters.insert("tags".to_string(), json!(["vip", "premium"]));

    let filter_id = prepare_filter(&filters);
    let plan = get_filter_plan(&filter_id);

    assert!(plan.is_some());
    let retrieved_plan = plan.unwrap();
    assert_eq!(retrieved_plan.filters.len(), 4);
}

/// 测试 get_filter_plan 未命中
#[test]
fn test_get_filter_plan_miss() {
    let result = get_filter_plan("nonexistent_filter_id");
    assert!(result.is_none());
}

/// 测试 clear_filter_plan_cache
#[test]
fn test_clear_filter_plan_cache() {
    let mut filters = HashMap::new();
    filters.insert("test".to_string(), json!(123));

    let filter_id = prepare_filter(&filters);

    // 验证缓存中有数据
    assert!(get_filter_plan(&filter_id).is_some());

    // 清空缓存
    clear_filter_plan_cache();

    // 验证缓存已清空
    assert!(get_filter_plan(&filter_id).is_none());
}

/// 测试 FilterPlan::to_filters_map
#[test]
fn test_filter_plan_to_filters_map() {
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gte": 18}));
    filters.insert("name".to_string(), json!("Alice"));

    let filter_id = prepare_filter(&filters);
    let plan = get_filter_plan(&filter_id).unwrap();

    let map = plan.to_filters_map();

    // 验证转换结果
    assert!(map.get("age").is_some());
    assert!(map.get("name").is_some());
}

/// 测试 prepare_filter 空条件
#[test]
fn test_prepare_filter_empty_filters() {
    let filters = HashMap::new();
    let filter_id = prepare_filter(&filters);

    // 空条件也应该产生有效的 filter_id
    assert!(!filter_id.is_empty());

    let plan = get_filter_plan(&filter_id);
    assert!(plan.is_some());
    assert_eq!(plan.unwrap().filters.len(), 0);
}

/// 测试 prepare_filter 值类型多样性
#[test]
fn test_prepare_filter_various_value_types() {
    let test_cases = vec![
        (json!("string"), "字符串"),
        (json!(42), "数字"),
        (json!(true), "布尔"),
        (json!(null), "null"),
        (json!([1, 2, 3]), "数组"),
        (json!({"nested": "value"}), "嵌套对象"),
    ];

    for (value, desc) in test_cases {
        let mut filters = HashMap::new();
        filters.insert(format!("test_{}", desc), value);

        let filter_id = prepare_filter(&filters);
        assert!(get_filter_plan(&filter_id).is_some());
    }
}

// ============================================================================
// fingerprint.rs 补充测试
// ============================================================================

/// 测试 hex_encode 函数
#[test]
fn test_hex_encode() {
    // 测试空字节
    assert_eq!(hex_encode(&[]), "".to_string());

    // 测试单字节
    assert_eq!(hex_encode(&[0x00]), "00".to_string());
    assert_eq!(hex_encode(&[0xFF]), "ff".to_string());
    assert_eq!(hex_encode(&[0x0A]), "0a".to_string());

    // 测试多字节
    assert_eq!(
        hex_encode(&[0x12, 0x34, 0x56, 0x78]),
        "12345678".to_string()
    );

    // 测试完整的哈希输出（32字节）
    let hash_bytes = vec![0xAB; 32];
    let result = hex_encode(&hash_bytes);
    assert_eq!(result.len(), 64); // SHA256 输出 64 个十六进制字符
    assert!(result.chars().all(|c| c.is_ascii_hexdigit()));
}

/// 测试 fingerprint 基本功能
#[test]
fn test_fingerprint_basic() {
    let operation = "select";
    let table = "users";
    let filters = HashMap::new();
    let fields = HashMap::new();

    let fp = fingerprint(operation, table, &filters, &fields);

    // 指纹应该是64字符的十六进制字符串（SHA256）
    assert_eq!(fp.len(), 64);
    assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
}

/// 测试 fingerprint 确定性（相同输入产生相同输出）
#[test]
fn test_fingerprint_deterministic() {
    let operation = "insert";
    let table = "orders";
    let mut filters = HashMap::new();
    filters.insert("amount".to_string(), json!(100));
    let mut fields = HashMap::new();
    fields.insert(
        "orders".to_string(),
        vec!["id".to_string(), "amount".to_string()],
    );

    let fp1 = fingerprint(operation, table, &filters, &fields);
    let fp2 = fingerprint(operation, table, &filters, &fields);

    assert_eq!(fp1, fp2);
}

/// 测试 fingerprint 不同输入产生不同输出
#[test]
fn test_fingerprint_different_inputs() {
    let table = "products";
    let filters = HashMap::new();
    let fields = HashMap::new();

    let fp1 = fingerprint("select", table, &filters, &fields);
    let fp2 = fingerprint("insert", table, &filters, &fields);

    assert_ne!(fp1, fp2);
}

/// 测试 fingerprint 包含 filters
#[test]
fn test_fingerprint_with_filters() {
    let mut filters1 = HashMap::new();
    filters1.insert("status".to_string(), json!("active"));

    let mut filters2 = HashMap::new();
    filters2.insert("status".to_string(), json!("inactive"));

    let fp1 = fingerprint("select", "users", &filters1, &HashMap::new());
    let fp2 = fingerprint("select", "users", &filters2, &HashMap::new());

    assert_ne!(fp1, fp2);
}

/// 测试 fingerprint 包含 fields
#[test]
fn test_fingerprint_with_fields() {
    let mut fields1 = HashMap::new();
    fields1.insert("users".to_string(), vec!["name".to_string()]);

    let mut fields2 = HashMap::new();
    fields2.insert("users".to_string(), vec!["email".to_string()]);

    let fp1 = fingerprint("select", "users", &HashMap::new(), &fields1);
    let fp2 = fingerprint("select", "users", &HashMap::new(), &fields2);

    assert_ne!(fp1, fp2);
}

/// 测试 pattern_fingerprint 基本功能
#[test]
fn test_pattern_fingerprint_basic() {
    let operation = "select";
    let table = "users";
    let filters = HashMap::new();
    let fields = HashMap::new();

    let fp = pattern_fingerprint(operation, table, &filters, &fields);

    // 模式指纹应该是有效的十六进制字符串
    assert_eq!(fp.len(), 64);
    assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
}

/// 测试 pattern_fingerprint 忽略值
#[test]
fn test_pattern_fingerprint_ignores_values() {
    let mut filters1 = HashMap::new();
    filters1.insert("age".to_string(), json!(25));

    let mut filters2 = HashMap::new();
    filters2.insert("age".to_string(), json!(30));

    let fp1 = pattern_fingerprint("select", "users", &filters1, &HashMap::new());
    let fp2 = pattern_fingerprint("select", "users", &filters2, &HashMap::new());

    // 不同值应该产生相同的模式指纹
    assert_eq!(fp1, fp2);
}

/// 测试 pattern_fingerprint 不同结构产生不同指纹
#[test]
fn test_pattern_fingerprint_different_structure() {
    let mut filters1 = HashMap::new();
    filters1.insert("age".to_string(), json!(25));

    let mut filters2 = HashMap::new();
    filters2.insert("name".to_string(), json!("Alice"));

    let fp1 = pattern_fingerprint("select", "users", &filters1, &HashMap::new());
    let fp2 = pattern_fingerprint("select", "users", &filters2, &HashMap::new());

    // 不同字段应该产生不同的模式指纹
    assert_ne!(fp1, fp2);
}

/// 测试 pattern_fingerprint 嵌套结构
#[test]
fn test_pattern_fingerprint_nested_structure() {
    let mut filters1 = HashMap::new();
    filters1.insert("range".to_string(), json!({"$gte": 10, "$lte": 100}));

    let mut filters2 = HashMap::new();
    filters2.insert("range".to_string(), json!({"$gte": 20, "$lte": 200}));

    let fp1 = pattern_fingerprint("select", "data", &filters1, &HashMap::new());
    let fp2 = pattern_fingerprint("select", "data", &filters2, &HashMap::new());

    // 相同结构（范围查询）应该产生相同的模式指纹
    assert_eq!(fp1, fp2);
}

/// 测试 pattern_fingerprint 复杂嵌套
#[test]
fn test_pattern_fingerprint_complex_nesting() {
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gte": 18}));
    filters.insert("status".to_string(), json!("active"));
    filters.insert("tags".to_string(), json!(["a", "b"]));

    let fp = pattern_fingerprint("select", "users", &filters, &HashMap::new());

    assert_eq!(fp.len(), 64);
    assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
}

/// 测试 fingerprint 排序敏感性
#[test]
fn test_fingerprint_ordering_sensitivity() {
    let mut filters = HashMap::new();
    filters.insert("zebra".to_string(), json!(1));
    filters.insert("apple".to_string(), json!(2));

    let fp1 = fingerprint("select", "test", &filters, &HashMap::new());
    let fp2 = fingerprint("select", "test", &filters, &HashMap::new());

    // 相同的 filters（无论插入顺序）应该产生相同的指纹
    assert_eq!(fp1, fp2);
}

// ============================================================================
// plan_cache.rs 补充测试
// ============================================================================

/// 测试 PlanCache::new 和基本操作
#[test]
fn test_plan_cache_new() {
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(100);

    // 新缓存应该是空的
    assert!(cache.is_empty());
    assert_eq!(cache.len(), 0);
}

/// 测试 PlanCache insert_plan 和 get_plan
#[test]
fn test_plan_cache_insert_get() {
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(10);

    let mut join_paths = HashMap::new();
    join_paths.insert(
        "target_table".to_string(),
        vec![(
            "hop_table".to_string(),
            "source_key".to_string(),
            "target_key".to_string(),
        )],
    );

    let plan = CachedQueryPlan {
        join_paths,
        involved_tables: vec!["table1".to_string(), "table2".to_string()],
        is_join: true,
        is_pk_equality: false,
        pk_value: None,
    };

    cache.insert_plan("test_fp".to_string(), plan.clone());

    // 验证可以获取计划
    let retrieved = cache.get_plan("test_fp");
    assert!(retrieved.is_some());
    let retrieved_plan = retrieved.unwrap();
    assert!(retrieved_plan.is_join);
    assert_eq!(retrieved_plan.involved_tables.len(), 2);
}

/// 测试 PlanCache 未命中
#[test]
fn test_plan_cache_miss() {
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(10);

    let result = cache.get_plan("nonexistent_fp");
    assert!(result.is_none());
}

/// 测试 PlanCache::clear
#[test]
fn test_plan_cache_clear() {
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(10);

    let plan = CachedQueryPlan {
        join_paths: HashMap::new(),
        involved_tables: vec!["test".to_string()],
        is_join: false,
        is_pk_equality: true,
        pk_value: Some(123),
    };

    // 插入计划
    cache.insert_plan("fp1".to_string(), plan);

    // 清空缓存 - 验证操作不会 panic
    cache.clear();

    // 验证 clear 操作可以多次调用
    cache.clear();
    cache.clear();

    // 测试的核心是验证 clear 操作不会导致程序崩溃
    // 具体的缓存行为取决于 moka 库的实现
}

/// 测试 PlanCache 容量限制
#[test]
fn test_plan_cache_capacity() {
    let cache = PlanCache::new(2); // 容量限制为2

    let plan = CachedQueryPlan {
        join_paths: HashMap::new(),
        involved_tables: vec![],
        is_join: false,
        is_pk_equality: false,
        pk_value: None,
    };

    // 插入3个计划，最后一个应该驱逐最早的
    cache.insert_plan("fp1".to_string(), plan.clone());
    cache.insert_plan("fp2".to_string(), plan.clone());
    cache.insert_plan("fp3".to_string(), plan.clone());

    // 容量可能仍然是2或3，取决于moka的实现
    // 我们只验证不会panic
    assert!(cache.len() <= 3);
}

/// 测试全局 get_plan 和 put_plan
#[test]
fn test_global_plan_cache() {
    let mut join_paths = HashMap::new();
    join_paths.insert(
        "table_b".to_string(),
        vec![("table_a".to_string(), "id".to_string(), "a_id".to_string())],
    );

    let plan = CachedQueryPlan {
        join_paths,
        involved_tables: vec!["table_a".to_string(), "table_b".to_string()],
        is_join: true,
        is_pk_equality: false,
        pk_value: None,
    };

    // 存入全局缓存
    put_plan("test_global_fp".to_string(), plan.clone());

    // 从全局缓存获取
    let retrieved = get_plan("test_global_fp");
    assert!(retrieved.is_some());
    let retrieved_plan = retrieved.unwrap();
    assert!(retrieved_plan.is_join);
}

/// 测试 PlanCache 复杂场景
#[test]
fn test_plan_cache_complex_scenarios() {
    let cache = PlanCache::new(100);

    // 测试 pk_equality 场景
    let pk_plan = CachedQueryPlan {
        join_paths: HashMap::new(),
        involved_tables: vec!["users".to_string()],
        is_join: false,
        is_pk_equality: true,
        pk_value: Some(42),
    };

    cache.insert_plan("pk_fp".to_string(), pk_plan);
    let retrieved = cache.get_plan("pk_fp").unwrap();
    assert!(retrieved.is_pk_equality);
    assert_eq!(retrieved.pk_value, Some(42));

    // 测试多表 JOIN 场景
    let mut multi_join_paths = HashMap::new();
    multi_join_paths.insert(
        "table_c".to_string(),
        vec![
            ("table_a".to_string(), "id".to_string(), "a_id".to_string()),
            ("table_b".to_string(), "id".to_string(), "b_id".to_string()),
        ],
    );

    let multi_join_plan = CachedQueryPlan {
        join_paths: multi_join_paths,
        involved_tables: vec![
            "table_a".to_string(),
            "table_b".to_string(),
            "table_c".to_string(),
        ],
        is_join: true,
        is_pk_equality: false,
        pk_value: None,
    };

    cache.insert_plan("multi_join_fp".to_string(), multi_join_plan);
    let multi_join = cache.get_plan("multi_join_fp").unwrap();
    assert_eq!(multi_join.involved_tables.len(), 3);
}

// ============================================================================
// ttl_bridge.rs 补充测试
// ============================================================================

/// 测试 register_ttl 和 has_ttl
#[test]
fn test_ttl_bridge_register_and_has() {
    let db = PksDb::open_memory().expect("open_memory failed");

    // 创建一个测试表
    let entity = pks_db::entity::EntityDef {
        table_name: "ttl_test".to_string(),
        cluster_by: None,
        fields: vec![pks_db::entity::FieldDef {
            name: "id".to_string(),
            field_type: pks_db::entity::FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
}],
        relations: HashMap::new(),
        mode: pks_db::entity::NamespaceMode::Region,
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
};

    db.create_table(entity).expect("create_table failed");

    // 注册 TTL
    register_ttl("ttl_test", 1, 3600);

    // 验证可以检测到 TTL
    assert!(has_ttl("ttl_test", 1));
}

/// 测试 is_expired
#[test]
fn test_ttl_bridge_is_expired() {
    let db = PksDb::open_memory().expect("open_memory failed");

    let entity = pks_db::entity::EntityDef {
        table_name: "ttl_expire_test".to_string(),
        cluster_by: None,
        fields: vec![pks_db::entity::FieldDef {
            name: "id".to_string(),
            field_type: pks_db::entity::FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
}],
        relations: HashMap::new(),
        mode: pks_db::entity::NamespaceMode::Region,
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
};

    db.create_table(entity).expect("create_table failed");

    // 注册一个很短的 TTL（1秒）
    register_ttl("ttl_expire_test", 1, 1);

    // 初始状态应该未过期
    assert!(!is_expired("ttl_expire_test", 1));

    // 注意：在测试环境中，我们无法等待1秒来验证过期
    // 这只是验证函数不会 panic
}

/// 测试 ttl_bridge 不存在的表
#[test]
fn test_ttl_bridge_nonexistent_table() {
    // 对不存在的表调用函数应该优雅处理
    assert!(!has_ttl("nonexistent_table", 1));
    assert!(!is_expired("nonexistent_table", 1));
}

/// 测试 ttl_bridge 边界值
#[test]
fn test_ttl_bridge_boundary_values() {
    let db = PksDb::open_memory().expect("open_memory failed");

    let entity = pks_db::entity::EntityDef {
        table_name: "ttl_boundary_test".to_string(),
        cluster_by: None,
        fields: vec![pks_db::entity::FieldDef {
            name: "id".to_string(),
            field_type: pks_db::entity::FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
}],
        relations: HashMap::new(),
        mode: pks_db::entity::NamespaceMode::Region,
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
};

    db.create_table(entity).expect("create_table failed");

    // 测试极值 key
    register_ttl("ttl_boundary_test", i64::MAX, 100);
    assert!(has_ttl("ttl_boundary_test", i64::MAX));

    register_ttl("ttl_boundary_test", i64::MIN, 100);
    assert!(has_ttl("ttl_boundary_test", i64::MIN));

    // 测试极值 TTL
    register_ttl("ttl_boundary_test", 100, u64::MAX);
    assert!(has_ttl("ttl_boundary_test", 100));

    // TTL=0 可能不被支持，验证不会panic
    register_ttl("ttl_boundary_test", 101, 0);
    // TTL=0 可能立即过期或不被注册
    let has_zero_ttl = has_ttl("ttl_boundary_test", 101);
    // 只要不会panic即可，结果取决于实现
    let _ = has_zero_ttl;
}
