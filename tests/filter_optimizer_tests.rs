/// filter_optimizer/optimizer.rs 覆盖率测试
/// 覆盖：FilterOptimizer 全公开方法 + FilterCondition / FilterGroup /
/// TableFilterContext / FilterStats / FilterStrategy /
/// select_strategy / estimate_selectivity / order_by_selectivity
use pks_db::storage::aeris_filter::AerisFilter;
use pks_db::storage::bloom::FieldBloomFilters;
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::filter_optimizer::{
    FilterCondition, FilterGroup, FilterOptimizer, FilterStats, FilterStrategy, TableFilterContext,
    estimate_selectivity, order_by_selectivity, select_strategy,
};
use pks_db::storage::zone_map::ZoneMap;

// ─── Helper ────────────────────────────────────────────────────

fn zm_range(min: f64, max: f64) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::F64(min),
        max: ColumnValue::F64(max),
        null_count: 0,
        distinct_count: 0,
    }
}

fn make_ctx(num_blocks: usize) -> TableFilterContext {
    TableFilterContext::new(num_blocks)
}

// ─── FilterOptimizer::new / Default ───────────────────────────

/// new() 创建优化器
#[test]
fn optimizer_new_creates_instance() {
    let opt = FilterOptimizer::new();
    let s = opt.stats();
    assert_eq!(s.total_blocks, 0);
    assert_eq!(s.queries_processed, 0);
}

/// Default 等同于 new()
#[test]
fn optimizer_default_equals_new() {
    let a = FilterOptimizer::new();
    let b = FilterOptimizer::default();
    assert_eq!(a.stats().total_blocks, b.stats().total_blocks);
}

// ─── filter() empty / trivial ──────────────────────────────────

/// 空 ctx（num_blocks=0）返回空候选
#[test]
fn filter_empty_context_returns_empty_candidates() {
    let mut opt = FilterOptimizer::new();
    let ctx = make_ctx(0);
    let (cands, stats) = opt.filter(&FilterGroup::new(), &ctx);
    assert!(cands.is_empty());
    assert_eq!(stats.total_blocks, 0);
    assert_eq!(stats.final_candidates, 0);
}

/// 空条件组返回全部块（无过滤）
#[test]
fn filter_empty_conditions_returns_all_blocks() {
    let mut opt = FilterOptimizer::new();
    let ctx = make_ctx(5);
    let (cands, stats) = opt.filter(&FilterGroup::new(), &ctx);
    assert_eq!(cands.len(), 5);
    assert_eq!(stats.final_candidates, 5);
    assert_eq!(stats.total_blocks, 5);
}

/// filter() 递增 queries_processed（需要非空条件触发完整管线）
#[test]
fn filter_increments_queries_processed() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(3);
    ctx.set_block_zone_map(0, "x", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(1, "x", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(2, "x", zm_range(0.0, 100.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::I64(50),
    });
    opt.filter(&cond, &ctx);
    assert_eq!(opt.stats().queries_processed, 1);
    opt.filter(&cond, &ctx);
    assert_eq!(opt.stats().queries_processed, 2);
}

// ─── filter() FullScan 策略 ────────────────────────────────────

/// 无索引时走 FullScan 返回全部块
#[test]
fn filter_no_indexes_full_scan() {
    let mut opt = FilterOptimizer::new();
    let ctx = make_ctx(4);
    let cond = FilterGroup::eq("x", ColumnValue::I64(1));
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands.len(), 4, "FullScan 应返回全部块");
}

// ─── filter() ZoneMap 过滤 ─────────────────────────────────────

/// ZoneMap Gt 剪枝：max<=v 的块被排除
#[test]
fn filter_zone_map_gt_prunes_blocks() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(3);
    ctx.set_block_zone_map(0, "age", zm_range(0.0, 5.0));
    ctx.set_block_zone_map(1, "age", zm_range(0.0, 50.0));
    ctx.set_block_zone_map(2, "age", zm_range(0.0, 10.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "age".into(),
        value: ColumnValue::I64(20),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands, vec![1]);
}

/// ZoneMap Gte 剪枝：max<v 的块被排除
#[test]
fn filter_zone_map_gte_prunes_blocks() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(2);
    ctx.set_block_zone_map(0, "score", zm_range(0.0, 10.0));
    ctx.set_block_zone_map(1, "score", zm_range(0.0, 20.0));
    let cond = FilterGroup::new().and(FilterCondition::Gte {
        field: "score".into(),
        value: ColumnValue::I64(10),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands.len(), 2);
}

/// ZoneMap Lt 剪枝：min>=v 的块被排除
#[test]
fn filter_zone_map_lt_prunes_blocks() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(3);
    ctx.set_block_zone_map(0, "val", zm_range(0.0, 10.0));
    ctx.set_block_zone_map(1, "val", zm_range(50.0, 100.0));
    ctx.set_block_zone_map(2, "val", zm_range(5.0, 15.0));
    let cond = FilterGroup::new().and(FilterCondition::Lt {
        field: "val".into(),
        value: ColumnValue::I64(20),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands.len(), 2);
    assert!(cands.contains(&0));
    assert!(cands.contains(&2));
}

/// ZoneMap Lte 剪枝
#[test]
fn filter_zone_map_lte_prunes_blocks() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(2);
    ctx.set_block_zone_map(0, "val", zm_range(0.0, 10.0));
    ctx.set_block_zone_map(1, "val", zm_range(20.0, 30.0));
    let cond = FilterGroup::new().and(FilterCondition::Lte {
        field: "val".into(),
        value: ColumnValue::I64(10),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands, vec![0]);
}

/// ZoneMap Between 剪枝
#[test]
fn filter_zone_map_between_prunes_blocks() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(3);
    ctx.set_block_zone_map(0, "x", zm_range(0.0, 5.0));
    ctx.set_block_zone_map(1, "x", zm_range(10.0, 20.0));
    ctx.set_block_zone_map(2, "x", zm_range(15.0, 25.0));
    let cond = FilterGroup::new().and(FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::I64(8),
        high: ColumnValue::I64(22),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands.len(), 2);
    assert!(cands.contains(&1));
    assert!(cands.contains(&2));
}

/// ZoneMap 缺失字段 → 保守放行
#[test]
fn filter_zone_map_missing_field_passes() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(2);
    ctx.set_block_zone_map(0, "other", zm_range(0.0, 10.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "age".into(),
        value: ColumnValue::I64(100),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands.len(), 2);
}

/// ZoneMap Contains 条件放行（无法用 ZoneMap 判断）
#[test]
fn filter_zone_map_contains_condition_passes() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(3);
    ctx.set_block_zone_map(
        0,
        "name",
        ZoneMap {
            min: ColumnValue::Null,
            max: ColumnValue::Null,
            null_count: 0,
            distinct_count: 0,
        },
    );
    ctx.set_block_zone_map(
        1,
        "name",
        ZoneMap {
            min: ColumnValue::Null,
            max: ColumnValue::Null,
            null_count: 0,
            distinct_count: 0,
        },
    );
    ctx.set_block_zone_map(
        2,
        "name",
        ZoneMap {
            min: ColumnValue::Null,
            max: ColumnValue::Null,
            null_count: 0,
            distinct_count: 0,
        },
    );
    let cond = FilterGroup::new().and(FilterCondition::Contains {
        field: "name".into(),
        pattern: "li".into(),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands.len(), 3);
}

// ─── filter() Bloom 过滤 ───────────────────────────────────────

/// Bloom 命中 → 保留
#[test]
fn filter_bloom_hit_passes() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(1);
    let mut bloom = FieldBloomFilters::new();
    bloom.insert("name", "alice", 100);
    ctx.set_block_bloom(0, bloom);
    let cond = FilterGroup::eq("name", ColumnValue::Str("alice".into()));
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands, vec![0]);
}

/// Bloom 未命中 → 排除
#[test]
fn filter_bloom_miss_prunes() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(1);
    let mut bloom = FieldBloomFilters::new();
    bloom.insert("name", "alice", 100);
    ctx.set_block_bloom(0, bloom);
    let cond = FilterGroup::eq("name", ColumnValue::Str("bob".into()));
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert!(cands.is_empty());
}

/// 块无 Bloom → 保守放行
#[test]
fn filter_no_bloom_passes() {
    let mut opt = FilterOptimizer::new();
    let ctx = make_ctx(2);
    let cond = FilterGroup::eq("name", ColumnValue::Str("missing".into()));
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands.len(), 2);
}

/// Bloom 无对应 field → 保守放行
#[test]
fn filter_bloom_no_field_passes() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(1);
    let mut bloom = FieldBloomFilters::new();
    bloom.insert("other_field", "x", 100);
    ctx.set_block_bloom(0, bloom);
    let cond = FilterGroup::eq("name", ColumnValue::Str("alice".into()));
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands, vec![0]);
}

// ─── filter() Aeris 过滤 ────────────────────────────────────────

/// Aeris 过滤：范围条件命中（纯范围条件）
#[test]
fn filter_aeris_range_hit_passes() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(3);
    let mut aeris = AerisFilter::new();
    aeris.add_block(0, 5);
    aeris.add_block(10, 20);
    aeris.add_block(0, 100);
    ctx.set_aeris("age", aeris);
    ctx.set_block_zone_map(0, "age", zm_range(0.0, 5.0));
    ctx.set_block_zone_map(1, "age", zm_range(10.0, 20.0));
    ctx.set_block_zone_map(2, "age", zm_range(0.0, 100.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "age".into(),
        value: ColumnValue::I64(3),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands.len(), 3);
}

/// Aeris 排除块（纯范围条件）
#[test]
fn filter_aeris_excludes_blocks() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(2);
    let mut aeris = AerisFilter::new();
    aeris.add_block(0, 5);
    aeris.add_block(100, 200);
    ctx.set_aeris("age", aeris);
    ctx.set_block_zone_map(0, "age", zm_range(0.0, 5.0));
    ctx.set_block_zone_map(1, "age", zm_range(100.0, 200.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "age".into(),
        value: ColumnValue::I64(50),
    });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands, vec![1]);
}

// ─── filter() 多条件 AND ────────────────────────────────────────

/// 双 ZoneMap 条件 AND 取交集
#[test]
fn filter_two_zone_map_conditions_and() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(2);
    ctx.set_block_zone_map(0, "a", zm_range(0.0, 10.0));
    ctx.set_block_zone_map(1, "a", zm_range(20.0, 30.0));
    ctx.set_block_zone_map(0, "b", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(1, "b", zm_range(0.0, 100.0));
    let cond = FilterGroup::new()
        .and(FilterCondition::Gt {
            field: "a".into(),
            value: ColumnValue::I64(15),
        })
        .and(FilterCondition::Lt {
            field: "b".into(),
            value: ColumnValue::I64(50),
        });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands, vec![1]);
}

/// Eq + Gt 组合（Bloom 负责 Eq，ZoneMap 负责 Gt）
#[test]
fn filter_eq_and_gt_combination() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(2);
    ctx.set_block_zone_map(0, "age", zm_range(0.0, 10.0));
    ctx.set_block_zone_map(1, "age", zm_range(20.0, 30.0));
    let mut bloom0 = FieldBloomFilters::new();
    bloom0.insert("name", "alice", 100);
    let mut bloom1 = FieldBloomFilters::new();
    bloom1.insert("name", "bob", 100);
    ctx.set_block_bloom(0, bloom0);
    ctx.set_block_bloom(1, bloom1);
    let cond =
        FilterGroup::eq("name", ColumnValue::Str("alice".into())).and(FilterCondition::Gt {
            field: "age".into(),
            value: ColumnValue::I64(5),
        });
    let (cands, _stats) = opt.filter(&cond, &ctx);
    assert_eq!(cands, vec![0]);
}

// ─── stats() / reset_stats() ────────────────────────────────────

/// stats() 返回过滤后的统计（需要非空条件触发管线更新 self.stats）
#[test]
fn stats_reflects_filter_results() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(4);
    ctx.set_block_zone_map(0, "a", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(1, "a", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(2, "a", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(3, "a", zm_range(0.0, 100.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "a".into(),
        value: ColumnValue::I64(50),
    });
    opt.filter(&cond, &ctx);
    let s = opt.stats();
    assert_eq!(s.total_blocks, 4);
    assert_eq!(s.queries_processed, 1);
}

/// reset_stats() 归零统计
#[test]
fn reset_stats_clears_all_fields() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(3);
    ctx.set_block_zone_map(0, "a", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(1, "a", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(2, "a", zm_range(0.0, 100.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "a".into(),
        value: ColumnValue::I64(50),
    });
    opt.filter(&cond, &ctx);
    assert_eq!(opt.stats().queries_processed, 1);
    opt.reset_stats();
    assert_eq!(opt.stats().queries_processed, 0);
    assert_eq!(opt.stats().total_blocks, 0);
}

// ─── FilterStats 方法 ──────────────────────────────────────────

/// pruning_rate：total=0 返回 0
#[test]
fn pruning_rate_zero_blocks_returns_zero() {
    let s = FilterStats::default();
    assert!((s.pruning_rate() - 0.0).abs() < f64::EPSILON);
}

/// pruning_rate：全部剪枝返回 1.0
#[test]
fn pruning_rate_full_prune_returns_one() {
    let s = FilterStats {
        total_blocks: 10,
        final_candidates: 0,
        ..Default::default()
    };
    assert!((s.pruning_rate() - 1.0).abs() < f64::EPSILON);
}

/// pruning_rate：部分剪枝
#[test]
fn pruning_rate_partial_prune() {
    let s = FilterStats {
        total_blocks: 10,
        final_candidates: 3,
        ..Default::default()
    };
    assert!((s.pruning_rate() - 0.7).abs() < f64::EPSILON);
}

/// aeris_contribution：total=0 返回 0
#[test]
fn aeris_contribution_zero_blocks_returns_zero() {
    let s = FilterStats::default();
    assert!((s.aeris_contribution() - 0.0).abs() < f64::EPSILON);
}

// ─── FilterCondition 方法 ──────────────────────────────────────

/// field() 返回字段名
#[test]
fn filter_condition_field_returns_name() {
    let c = FilterCondition::Eq {
        field: "age".into(),
        value: ColumnValue::I64(25),
    };
    assert_eq!(c.field(), "age");
}

/// field() 对 Gt 返回字段名
#[test]
fn filter_condition_field_gt() {
    let c = FilterCondition::Gt {
        field: "score".into(),
        value: ColumnValue::F64(3.5),
    };
    assert_eq!(c.field(), "score");
}

/// field() 对 Contains 返回字段名
#[test]
fn filter_condition_field_contains() {
    let c = FilterCondition::Contains {
        field: "desc".into(),
        pattern: "test".into(),
    };
    assert_eq!(c.field(), "desc");
}

// ─── FilterCondition is_range / is_equality ────────────────────

/// is_range 对 Gt 返回 true
#[test]
fn is_range_gt_returns_true() {
    let c = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::I64(1),
    };
    assert!(c.is_range());
}

/// is_range 对 Eq 返回 false
#[test]
fn is_range_eq_returns_false() {
    let c = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::I64(1),
    };
    assert!(!c.is_range());
}

/// is_equality 对 Eq 返回 true
#[test]
fn is_equality_eq_returns_true() {
    let c = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::I64(1),
    };
    assert!(c.is_equality());
}

/// is_equality 对 Gt 返回 false
#[test]
fn is_equality_gt_returns_false() {
    let c = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::I64(1),
    };
    assert!(!c.is_equality());
}

// ─── FilterCondition numeric_range ─────────────────────────────

/// Gt i64 范围
#[test]
fn numeric_range_gt_i64() {
    let c = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::I64(5),
    };
    assert_eq!(c.numeric_range(), Some((6, i64::MAX)));
}

/// Gte f64 范围
/// H63 修复后：Gte 对浮点值取 ceil 作为下界——满足 `x >= 3.7` 的最小整数是 4，
/// 因此 ZoneMap 下界为 4（旧实现按 as_i64 截断为 3 是错误的，3 不满足 >= 3.7）。
#[test]
fn numeric_range_gte_f64() {
    let c = FilterCondition::Gte {
        field: "x".into(),
        value: ColumnValue::F64(3.7),
    };
    assert_eq!(c.numeric_range(), Some((4, i64::MAX)));
}

/// Lt i64 范围
#[test]
fn numeric_range_lt_i64() {
    let c = FilterCondition::Lt {
        field: "x".into(),
        value: ColumnValue::I64(10),
    };
    assert_eq!(c.numeric_range(), Some((i64::MIN, 9)));
}

/// Between i64 范围
#[test]
fn numeric_range_between_i64() {
    let c = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::I64(5),
        high: ColumnValue::I64(15),
    };
    assert_eq!(c.numeric_range(), Some((5, 15)));
}

/// Eq 无 numeric_range
#[test]
fn numeric_range_eq_returns_none() {
    let c = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::I64(1),
    };
    assert_eq!(c.numeric_range(), None);
}

/// Contains 无 numeric_range
#[test]
fn numeric_range_contains_returns_none() {
    let c = FilterCondition::Contains {
        field: "x".into(),
        pattern: "a".into(),
    };
    assert_eq!(c.numeric_range(), None);
}

// ─── FilterGroup 构造器 ────────────────────────────────────────

/// eq() 创建单条件组
#[test]
fn filter_group_eq_builder() {
    let g = FilterGroup::eq("name", ColumnValue::Str("alice".into()));
    assert_eq!(g.conditions.len(), 1);
    assert_eq!(g.conditions[0].field(), "name");
}

/// and() 链式添加条件
#[test]
fn filter_group_and_chaining() {
    let g = FilterGroup::new()
        .and(FilterCondition::Eq {
            field: "a".into(),
            value: ColumnValue::I64(1),
        })
        .and(FilterCondition::Gt {
            field: "b".into(),
            value: ColumnValue::I64(10),
        });
    assert_eq!(g.conditions.len(), 2);
    assert_eq!(g.conditions[0].field(), "a");
    assert_eq!(g.conditions[1].field(), "b");
}

/// group_by_field 分组条件
#[test]
fn group_by_field_groups_conditions() {
    let g = FilterGroup::new()
        .and(FilterCondition::Gt {
            field: "age".into(),
            value: ColumnValue::I64(18),
        })
        .and(FilterCondition::Lt {
            field: "age".into(),
            value: ColumnValue::I64(65),
        })
        .and(FilterCondition::Eq {
            field: "name".into(),
            value: ColumnValue::Str("alice".into()),
        });
    // group_by_field 已移除：内联按 field 名分组（行为等价）
    let mut groups: std::collections::HashMap<&str, Vec<&FilterCondition>> =
        std::collections::HashMap::new();
    for c in &g.conditions {
        groups.entry(c.field()).or_default().push(c);
    }
    assert_eq!(groups.len(), 2);
    assert_eq!(groups.get("age").unwrap().len(), 2);
    assert_eq!(groups.get("name").unwrap().len(), 1);
}

// ─── TableFilterContext ────────────────────────────────────────

/// new() 创建指定块数的上下文
#[test]
fn table_filter_context_new_creates_blocks() {
    let ctx = TableFilterContext::new(3);
    assert_eq!(ctx.num_blocks, 3);
    assert_eq!(ctx.block_metas.len(), 3);
    assert!(ctx.aeris_filters.is_empty());
}

/// 零块上下文
#[test]
fn table_filter_context_zero_blocks() {
    let ctx = TableFilterContext::new(0);
    assert_eq!(ctx.num_blocks, 0);
    assert!(ctx.block_metas.is_empty());
}

/// set_block_zone_map OOB 保护
#[test]
fn set_block_zone_map_oob_ignored() {
    let mut ctx = TableFilterContext::new(2);
    ctx.set_block_zone_map(5, "x", zm_range(0.0, 1.0));
    assert!(ctx.block_metas[0].zone_maps.is_empty());
}

// ─── select_strategy ───────────────────────────────────────────

/// 空条件 → FullScan
#[test]
fn select_strategy_empty_conditions_full_scan() {
    let ctx = make_ctx(3);
    let s = select_strategy(&FilterGroup::new(), &ctx);
    assert_eq!(s, FilterStrategy::FullScan);
}

/// 有 Aeris + Bloom → FullCascade
#[test]
fn select_strategy_aeris_and_bloom_full_cascade() {
    let mut ctx = make_ctx(1);
    let mut aeris = AerisFilter::new();
    aeris.add_block(0, 10);
    ctx.set_aeris("age", aeris);
    let mut bloom = FieldBloomFilters::new();
    bloom.insert("name", "x", 100);
    ctx.set_block_bloom(0, bloom);
    let cond = FilterGroup::new()
        .and(FilterCondition::Gt {
            field: "age".into(),
            value: ColumnValue::I64(5),
        })
        .and(FilterCondition::Eq {
            field: "name".into(),
            value: ColumnValue::Str("x".into()),
        });
    assert_eq!(select_strategy(&cond, &ctx), FilterStrategy::FullCascade);
}

/// 有 Aeris 无 Bloom → RangeOnly
#[test]
fn select_strategy_aeris_only_range_only() {
    let mut ctx = make_ctx(1);
    let mut aeris = AerisFilter::new();
    aeris.add_block(0, 10);
    ctx.set_aeris("age", aeris);
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "age".into(),
        value: ColumnValue::I64(5),
    });
    assert_eq!(select_strategy(&cond, &ctx), FilterStrategy::RangeOnly);
}

/// 有 Bloom 无 Aeris → EqualityOnly
#[test]
fn select_strategy_bloom_only_equality_only() {
    let mut ctx = make_ctx(1);
    let mut bloom = FieldBloomFilters::new();
    bloom.insert("name", "x", 100);
    ctx.set_block_bloom(0, bloom);
    let cond = FilterGroup::eq("name", ColumnValue::Str("x".into()));
    assert_eq!(select_strategy(&cond, &ctx), FilterStrategy::EqualityOnly);
}

/// 仅 ZoneMap 无 Aeris/Bloom → ZoneMapOnly
#[test]
fn select_strategy_zone_map_only() {
    let mut ctx = make_ctx(1);
    ctx.set_block_zone_map(0, "age", zm_range(0.0, 100.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "age".into(),
        value: ColumnValue::I64(50),
    });
    assert_eq!(select_strategy(&cond, &ctx), FilterStrategy::ZoneMapOnly);
}

/// 无任何索引 → FullScan
#[test]
fn select_strategy_no_indexes_full_scan() {
    let ctx = make_ctx(1);
    let cond = FilterGroup::new().and(FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::I64(1),
    });
    assert_eq!(select_strategy(&cond, &ctx), FilterStrategy::FullScan);
}

// ─── estimate_selectivity ──────────────────────────────────────

/// Eq 无 ZoneMap → 默认 0.1
#[test]
fn estimate_selectivity_eq_no_zm_default() {
    let c = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::I64(1),
    };
    let sel = estimate_selectivity(&c, None);
    assert!((sel - 0.1).abs() < f64::EPSILON);
}

/// Eq 有 distinct_count → 1/distinct_count
#[test]
fn estimate_selectivity_eq_with_distinct() {
    let c = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::I64(1),
    };
    let zm = ZoneMap {
        min: ColumnValue::I64(0),
        max: ColumnValue::I64(99),
        null_count: 0,
        distinct_count: 10,
    };
    let sel = estimate_selectivity(&c, Some(&zm));
    assert!((sel - 0.1).abs() < f64::EPSILON);
}

/// Gt 恒返回 0.4
#[test]
fn estimate_selectivity_gt_fixed() {
    let c = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::I64(1),
    };
    assert!((estimate_selectivity(&c, None) - 0.4).abs() < f64::EPSILON);
}

/// Contains 恒返回 0.3
#[test]
fn estimate_selectivity_contains_fixed() {
    let c = FilterCondition::Contains {
        field: "x".into(),
        pattern: "a".into(),
    };
    assert!((estimate_selectivity(&c, None) - 0.3).abs() < f64::EPSILON);
}

/// Between 有 ZoneMap 计算比例
#[test]
fn estimate_selectivity_between_with_zm() {
    let c = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::I64(20),
        high: ColumnValue::I64(40),
    };
    let zm = ZoneMap {
        min: ColumnValue::I64(0),
        max: ColumnValue::I64(100),
        null_count: 0,
        distinct_count: 0,
    };
    let sel = estimate_selectivity(&c, Some(&zm));
    assert!((sel - 0.2).abs() < 0.01);
}

// ─── order_by_selectivity ──────────────────────────────────────

/// 空条件返回空
#[test]
fn order_by_selectivity_empty_returns_empty() {
    let ctx = make_ctx(0);
    let result = order_by_selectivity(&[], &ctx);
    assert!(result.is_empty());
}

/// 多条件按选择性升序
#[test]
fn order_by_selectivity_sorts_by_selectivity() {
    let ctx = make_ctx(0);
    let conds = vec![
        FilterCondition::Eq {
            field: "a".into(),
            value: ColumnValue::I64(1),
        },
        FilterCondition::Gt {
            field: "b".into(),
            value: ColumnValue::I64(1),
        },
        FilterCondition::Contains {
            field: "c".into(),
            pattern: "x".into(),
        },
    ];
    let result = order_by_selectivity(&conds, &ctx);
    assert_eq!(result.len(), 3);
    assert_eq!(result[0], 0);
    assert_eq!(result[2], 1);
}

// ─── 多查询累积统计 ────────────────────────────────────────────

/// 多次 filter 统计累积
#[test]
fn multiple_filters_accumulate_stats() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = make_ctx(3);
    ctx.set_block_zone_map(0, "a", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(1, "a", zm_range(0.0, 100.0));
    ctx.set_block_zone_map(2, "a", zm_range(0.0, 100.0));
    let cond = FilterGroup::new().and(FilterCondition::Gt {
        field: "a".into(),
        value: ColumnValue::I64(50),
    });
    opt.filter(&cond, &ctx);
    opt.filter(&cond, &ctx);
    assert_eq!(opt.stats().queries_processed, 2);
}
