//! vector/ivf2.rs 覆盖率测试 — IVF² 融合索引
//!
//! 对标 src/storage/vector/ivf2.rs：
//! - Ivf2Config：配置结构体（default 分支 + 各字段赋值）
//! - AttrValue/AttrFilter：属性值类型枚举 + 过滤条件枚举
//! - Ivf2Index::new：构造函数
//! - Ivf2Index::insert：插入向量（维度校验 + 连续存储 + 属性倒排 + 聚类分配 + 分裂逻辑）
//! - Ivf2Index::is_ready：就绪状态检查
//! - Ivf2Index::cluster_count：聚类数量统计
//! - Ivf2Index::stats：统计信息（vector_count/cluster_count/attr_count/avg_cluster_size）
//! - Ivf2Index::search：核心搜索（属性过滤 + IVF 分区 + 双路径分支 + 排序截断）
//! - Ivf2Index::get_vector：私有方法（通过 search/insert 间接覆盖）
//! - Ivf2Index::find_nearest_centroid：私有方法（通过 insert 间接覆盖）
//! - ivf2_helpers::apply_filters：属性过滤辅助
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA 模式 + 精确断言）。

use pks_db::storage::vector::{AttrFilter, AttrValue, DistanceMetric, Ivf2Config, Ivf2Index};
use std::collections::HashMap;

/// 测试 Ivf2Config::default() 默认配置正确性。
#[test]
fn ivf2_config_default_values_correct() {
    let config = Ivf2Config::default();
    assert_eq!(config.dim, 128, "默认维度应为 128");
    assert_eq!(config.nlist, 256, "默认聚类数应为 256");
    assert_eq!(config.nprobe, 8, "默认 nprobe 应为 8");
    assert_eq!(
        config.metric,
        DistanceMetric::Cosine,
        "默认距离度量应为 Cosine"
    );
}

/// 测试自定义配置赋值。
#[test]
fn ivf2_config_custom_values_applied() {
    let config = Ivf2Config {
        dim: 64,
        nlist: 128,
        nprobe: 4,
        metric: DistanceMetric::InnerProduct,
    };
    assert_eq!(config.dim, 64);
    assert_eq!(config.nlist, 128);
    assert_eq!(config.nprobe, 4);
    assert_eq!(config.metric, DistanceMetric::InnerProduct);
}

/// 测试 AttrValue 类型的 Eq/Hash 行为（通过 HashMap 验证）。
#[test]
fn attr_value_eq_hash_works() {
    let mut map = HashMap::new();
    map.insert(AttrValue::Str("tag".into()), "value1");
    map.insert(AttrValue::Int(42), "value2");
    map.insert(AttrValue::Bool(true), "value3");

    assert_eq!(map.get(&AttrValue::Str("tag".into())), Some(&"value1"));
    assert_eq!(map.get(&AttrValue::Int(42)), Some(&"value2"));
    assert_eq!(map.get(&AttrValue::Bool(true)), Some(&"value3"));
    assert_eq!(map.len(), 3);
}

/// 测试 AttrValue::Str 克隆。
#[test]
fn attr_value_clone_str() {
    let v = AttrValue::Str("test".into());
    let v2 = v.clone();
    match v2 {
        AttrValue::Str(s) => assert_eq!(s, "test"),
        _ => panic!("Expected Str"),
    }
}

/// 测试 AttrValue::Int 克隆。
#[test]
fn attr_value_clone_int() {
    let v = AttrValue::Int(42);
    let v2 = v.clone();
    match v2 {
        AttrValue::Int(i) => assert_eq!(i, 42),
        _ => panic!("Expected Int"),
    }
}

/// 测试 AttrValue::Bool 克隆。
#[test]
fn attr_value_clone_bool() {
    let v = AttrValue::Bool(true);
    let v2 = v.clone();
    match v2 {
        AttrValue::Bool(b) => assert_eq!(b, true),
        _ => panic!("Expected Bool"),
    }
}

/// 测试 Ivf2Index::new 空索引初始状态。
#[test]
fn ivf2_index_new_empty_state() {
    let config = Ivf2Config {
        dim: 4,
        nlist: 16,
        nprobe: 2,
        metric: DistanceMetric::Cosine,
    };
    let index = Ivf2Index::new(config);
    assert!(!index.is_ready(), "空索引不应就绪");
    assert_eq!(index.cluster_count(), 0, "空索引聚类数应为 0");
    let stats = index.stats();
    assert_eq!(stats.vector_count, 0);
    assert_eq!(stats.cluster_count, 0);
    assert_eq!(stats.attr_count, 0);
    assert_eq!(stats.avg_cluster_size, 0.0);
}

/// 测试向量维度不匹配时被跳过并产生 warn（通过 insert 次数验证）。
#[test]
fn ivf2_insert_dim_mismatch_skipped() {
    let config = Ivf2Config {
        dim: 4,
        nlist: 16,
        nprobe: 2,
        metric: DistanceMetric::Cosine,
    };
    let mut index = Ivf2Index::new(config);

    // 维度不匹配：5 维 vs 4 维
    let wrong_dim_vector = vec![1.0, 2.0, 3.0, 4.0, 5.0];
    let attrs = HashMap::new();
    index.insert(1, wrong_dim_vector, attrs);

    // 向量未被插入
    assert_eq!(index.stats().vector_count, 0);
    assert!(!index.is_ready());
}

/// 测试第一个向量插入：创建第一个聚类。
#[test]
fn ivf2_insert_first_vector_creates_first_cluster() {
    let config = Ivf2Config {
        dim: 4,
        nlist: 16,
        nprobe: 2,
        metric: DistanceMetric::Cosine,
    };
    let mut index = Ivf2Index::new(config);

    let vector = vec![1.0, 0.0, 0.0, 0.0];
    let mut attrs = HashMap::new();
    attrs.insert("tag".into(), AttrValue::Str("red".into()));
    index.insert(1, vector, attrs);

    assert_eq!(index.stats().vector_count, 1);
    assert_eq!(index.cluster_count(), 1);
    assert_eq!(index.stats().attr_count, 1);
    assert!(index.is_ready(), "有第一个聚类后应就绪");
}

/// 测试多个向量插入同一聚类（无分裂）。
#[test]
fn ivf2_insert_multiple_vectors_same_cluster() {
    let config = Ivf2Config {
        dim: 4,
        nlist: 16,
        nprobe: 2,
        metric: DistanceMetric::Cosine,
    };
    let mut index = Ivf2Index::new(config);

    // 前 50 个向量都很接近，应在同一聚类
    for i in 0..50 {
        let vector = vec![1.0 + (i as f32) * 0.001, 0.0, 0.0, 0.0];
        let attrs = HashMap::new();
        index.insert(i, vector, attrs);
    }

    assert_eq!(index.stats().vector_count, 50);
    // nlist = 16，应该只有 1 个聚类（还没达到分裂阈值）
    assert_eq!(index.cluster_count(), 1);
    assert_eq!(index.stats().avg_cluster_size, 50.0);
}

/// 测试向量聚类分裂逻辑：足够多向量触发新聚类创建。
#[test]
fn ivf2_insert_triggers_cluster_split() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 10,
        nprobe: 2,
        metric: DistanceMetric::Cosine,
    };
    let mut index = Ivf2Index::new(config);

    // avg_per_cluster = nlist = 10，split_threshold = min(raw, avg*2).max(64)
    // 当有 64+ 个向量且 centroid.len < nlist 时触发分裂
    for i in 0..200 {
        let f = (i % 2) as f32 * 0.5; // 两个不同方向的向量
        let vector = vec![1.0 + f * 0.1, 0.0 + f * 0.1];
        let attrs = HashMap::new();
        index.insert(i as u64, vector, attrs);
    }

    let stats = index.stats();
    assert_eq!(stats.vector_count, 200);
    assert!(stats.cluster_count > 1, "应有多个聚类（已触发分裂）");
    assert!(index.is_ready());
}

/// 测试空索引搜索：无向量时返回空结果。
#[test]
fn ivf2_search_empty_index_returns_empty() {
    let config = Ivf2Config {
        dim: 4,
        nlist: 16,
        nprobe: 2,
        metric: DistanceMetric::Cosine,
    };
    let index = Ivf2Index::new(config);

    let query = vec![1.0, 2.0, 3.0, 4.0];
    let results = index.search(&query, 10, &[]);
    assert!(results.is_empty());
}

/// 测试单个向量搜索：只有一个聚类，返回该向量。
#[test]
fn ivf2_search_single_vector_returns_it() {
    let config = Ivf2Config {
        dim: 4,
        nlist: 16,
        nprobe: 2,
        metric: DistanceMetric::Cosine,
    };
    let mut index = Ivf2Index::new(config);

    let vector = vec![1.0, 0.0, 0.0, 0.0];
    index.insert(1, vector.clone(), HashMap::new());

    let results = index.search(&vector, 10, &[]);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
    // 与自身的距离应为 0
    assert!(
        results[0].1.abs() < 1e-6,
        "距离应接近 0，实际 {}",
        results[0].1
    );
}

/// 测试无过滤条件的搜索：覆盖 IVF 无属性过滤分支（else 分支）。
#[test]
fn ivf2_search_without_filters_covers_ivf_branch() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 2,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    index.insert(1, vec![0.0, 0.0], HashMap::new());
    index.insert(2, vec![1.0, 1.0], HashMap::new());
    index.insert(3, vec![0.1, 0.1], HashMap::new());

    // nprobe=2，覆盖所有聚类
    let results = index.search(&[0.0, 0.0], 2, &[]);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].0, 1, "最近应为 id=1");
    assert_eq!(results[1].0, 3, "次近应为 id=3");
}

/// 测试 AttrFilter::Eq 属性过滤：只返回匹配属性的向量。
#[test]
fn ivf2_search_with_eq_filter_returns_matched() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    // 插入带属性 "color" 的向量
    let mut attrs_red = HashMap::new();
    attrs_red.insert("color".into(), AttrValue::Str("red".into()));
    index.insert(1, vec![0.0, 0.0], attrs_red);

    let mut attrs_blue = HashMap::new();
    attrs_blue.insert("color".into(), AttrValue::Str("blue".into()));
    index.insert(2, vec![1.0, 1.0], attrs_blue);

    let mut attrs_red2 = HashMap::new();
    attrs_red2.insert("color".into(), AttrValue::Str("red".into()));
    index.insert(3, vec![0.2, 0.2], attrs_red2);

    // 只查 color=red
    let filter = AttrFilter::Eq("color".into(), AttrValue::Str("red".into()));
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert_eq!(results.len(), 2, "应返回 2 个 red 向量");
    let ids: std::collections::HashSet<u64> = results.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&3));
}

/// 测试 AttrFilter::In 多值过滤：返回集合中任一匹配的向量。
#[test]
fn ivf2_search_with_in_filter_returns_union() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut a1 = HashMap::new();
    a1.insert("cat".into(), AttrValue::Int(10));
    index.insert(1, vec![0.0, 0.0], a1);

    let mut a2 = HashMap::new();
    a2.insert("cat".into(), AttrValue::Int(20));
    index.insert(2, vec![1.0, 1.0], a2);

    let mut a3 = HashMap::new();
    a3.insert("cat".into(), AttrValue::Int(30));
    index.insert(3, vec![2.0, 2.0], a3);

    // 查 cat IN [10, 30]
    let filter = AttrFilter::In("cat".into(), vec![AttrValue::Int(10), AttrValue::Int(30)]);
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert_eq!(results.len(), 2, "应返回 cat=10 和 cat=30");
    let ids: std::collections::HashSet<u64> = results.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&3));
    assert!(!ids.contains(&2));
}

/// 测试 AttrFilter::Range 范围过滤：返回 Int 属性落在区间内的向量。
#[test]
fn ivf2_search_with_range_filter_returns_in_range() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut a1 = HashMap::new();
    a1.insert("score".into(), AttrValue::Int(50));
    index.insert(1, vec![0.0, 0.0], a1);

    let mut a2 = HashMap::new();
    a2.insert("score".into(), AttrValue::Int(80));
    index.insert(2, vec![1.0, 1.0], a2);

    let mut a3 = HashMap::new();
    a3.insert("score".into(), AttrValue::Int(90));
    index.insert(3, vec![2.0, 2.0], a3);

    // 查 score 在 [60, 90]
    let filter = AttrFilter::Range("score".into(), 60, 90);
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert_eq!(results.len(), 2, "应返回 score=80 和 score=90");
    let ids: std::collections::HashSet<u64> = results.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&2));
    assert!(ids.contains(&3));
}

/// 测试多过滤条件交集：同时满足两个 AttrFilter 才返回。
#[test]
fn ivf2_search_multiple_filters_intersection() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut a1 = HashMap::new();
    a1.insert("color".into(), AttrValue::Str("red".into()));
    a1.insert("cat".into(), AttrValue::Int(10));
    index.insert(1, vec![0.0, 0.0], a1);

    let mut a2 = HashMap::new();
    a2.insert("color".into(), AttrValue::Str("red".into()));
    a2.insert("cat".into(), AttrValue::Int(20));
    index.insert(2, vec![1.0, 1.0], a2);

    let mut a3 = HashMap::new();
    a3.insert("color".into(), AttrValue::Str("blue".into()));
    a3.insert("cat".into(), AttrValue::Int(10));
    index.insert(3, vec![2.0, 2.0], a3);

    // 同时满足 color=red AND cat=10 → 只有 id=1
    let filters = vec![
        AttrFilter::Eq("color".into(), AttrValue::Str("red".into())),
        AttrFilter::Eq("cat".into(), AttrValue::Int(10)),
    ];
    let results = index.search(&[0.0, 0.0], 10, &filters);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
}

/// 测试不匹配属性的过滤返回空结果。
#[test]
fn ivf2_search_eq_filter_no_match_returns_empty() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut attrs = HashMap::new();
    attrs.insert("color".into(), AttrValue::Str("red".into()));
    index.insert(1, vec![0.0, 0.0], attrs);

    let filter = AttrFilter::Eq("color".into(), AttrValue::Str("green".into()));
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert!(results.is_empty(), "无匹配属性应返回空");
}

/// 测试 k 截断：结果数量不超过 k。
#[test]
fn ivf2_search_truncates_to_k() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    // 插入 5 个向量
    for i in 0..5u64 {
        let v = vec![i as f32 * 0.1, i as f32 * 0.1];
        index.insert(i, v, HashMap::new());
    }

    // k=3，只返回最近 3 个
    let results = index.search(&[0.0, 0.0], 3, &[]);
    assert_eq!(results.len(), 3, "结果应被截断为 k=3");
}

/// 测试 Range 过滤不命中（Int 属性不在区间）。
#[test]
fn ivf2_search_range_filter_out_of_range_returns_empty() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut attrs = HashMap::new();
    attrs.insert("score".into(), AttrValue::Int(10));
    index.insert(1, vec![0.0, 0.0], attrs);

    // score=10 不在 [50, 100]
    let filter = AttrFilter::Range("score".into(), 50, 100);
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert!(results.is_empty());
}

/// 测试 In 过滤无匹配（属性值不在集合内）。
#[test]
fn ivf2_search_in_filter_no_match_returns_empty() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut attrs = HashMap::new();
    attrs.insert("color".into(), AttrValue::Str("red".into()));
    index.insert(1, vec![0.0, 0.0], attrs);

    let filter = AttrFilter::In(
        "color".into(),
        vec![
            AttrValue::Str("green".into()),
            AttrValue::Str("blue".into()),
        ],
    );
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert!(results.is_empty());
}

/// 测试不同属性名不存在的过滤（倒排索引中无该 key）。
#[test]
fn ivf2_search_eq_filter_unknown_attr_returns_empty() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut attrs = HashMap::new();
    attrs.insert("color".into(), AttrValue::Str("red".into()));
    index.insert(1, vec![0.0, 0.0], attrs);

    // 查 "size" 属性（不存在）
    let filter = AttrFilter::Eq("size".into(), AttrValue::Int(10));
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert!(results.is_empty());
}

/// 测试 Range 过滤跳过非 Int 类型属性。
#[test]
fn ivf2_search_range_filter_skips_non_int_attrs() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    // "score" 的值是 Str 类型，Range 过滤应跳过
    let mut attrs = HashMap::new();
    attrs.insert("score".into(), AttrValue::Str("high".into()));
    index.insert(1, vec![0.0, 0.0], attrs);

    let filter = AttrFilter::Range("score".into(), 0, 100);
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert!(results.is_empty(), "Range 应跳过非 Int 属性");
}

/// 测试 InnerProduct 度量的搜索（覆盖 DistanceMetric 分支）。
#[test]
fn ivf2_search_inner_product_metric() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::InnerProduct,
    };
    let mut index = Ivf2Index::new(config);

    index.insert(1, vec![1.0, 1.0], HashMap::new());
    index.insert(2, vec![2.0, 2.0], HashMap::new());

    let results = index.search(&[1.0, 1.0], 2, &[]);
    assert_eq!(results.len(), 2);
    // InnerProduct 下 id=2 内积更大（距离更小，如果用 1-IP）
    assert_eq!(results[0].0, 2);
}

/// 测试 stats 在多属性场景下的 attr_count 正确性。
#[test]
fn ivf2_stats_multiple_attrs_count_correct() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 2,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut a1 = HashMap::new();
    a1.insert("color".into(), AttrValue::Str("red".into()));
    a1.insert("cat".into(), AttrValue::Int(10));
    index.insert(1, vec![0.0, 0.0], a1);

    let mut a2 = HashMap::new();
    a2.insert("color".into(), AttrValue::Str("blue".into()));
    a2.insert("size".into(), AttrValue::Int(5));
    index.insert(2, vec![1.0, 1.0], a2);

    let stats = index.stats();
    assert_eq!(stats.vector_count, 2);
    assert_eq!(stats.attr_count, 3, "应有 3 个不同属性名：color/cat/size");
    assert!(stats.avg_cluster_size > 0.0);
}

/// 测试 Bool 类型属性的过滤。
#[test]
fn ivf2_search_eq_filter_bool_attr() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    let mut a1 = HashMap::new();
    a1.insert("active".into(), AttrValue::Bool(true));
    index.insert(1, vec![0.0, 0.0], a1);

    let mut a2 = HashMap::new();
    a2.insert("active".into(), AttrValue::Bool(false));
    index.insert(2, vec![1.0, 1.0], a2);

    let filter = AttrFilter::Eq("active".into(), AttrValue::Bool(true));
    let results = index.search(&[0.0, 0.0], 10, &[filter]);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
}

/// 测试重复 id 插入：覆盖旧向量（vector_offsets 被覆盖，但旧数据留在 vector_data）。
#[test]
fn ivf2_insert_duplicate_id_overwrites() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 2,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    index.insert(1, vec![1.0, 1.0], HashMap::new());
    index.insert(1, vec![2.0, 2.0], HashMap::new());

    // vectors.len() 统计去重后的，应为 1
    assert_eq!(index.stats().vector_count, 1);
}

/// 测试 nprobe=1 时只搜索最近的 1 个聚类。
#[test]
fn ivf2_search_nprobe_1_only_nearest_cluster() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 1,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);

    // 触发分裂创建多聚类
    for i in 0..200u64 {
        let f = (i % 2) as f32;
        index.insert(i, vec![f * 10.0, f * 10.0], HashMap::new());
    }

    assert!(index.cluster_count() > 1, "应有多个聚类");
    // nprobe=1 只扫最近 1 个聚类
    let results = index.search(&[0.0, 0.0], 5, &[]);
    assert!(!results.is_empty(), "至少应返回部分结果");
}

/// 测试 AttrValue Debug 格式化。
#[test]
fn attr_value_debug_format() {
    let v = AttrValue::Str("test".into());
    let debug_str = format!("{:?}", v);
    assert!(debug_str.contains("Str"), "Debug 应包含变体名");

    let v2 = AttrValue::Int(42);
    assert!(format!("{:?}", v2).contains("Int"));

    let v3 = AttrValue::Bool(true);
    assert!(format!("{:?}", v3).contains("Bool"));
}

/// 测试 AttrFilter Debug 与 Clone。
#[test]
fn attr_filter_clone_and_debug() {
    let f1 = AttrFilter::Eq("k".into(), AttrValue::Int(1));
    let f2 = f1.clone();
    let _ = format!("{:?}", f1);
    // Clone 后语义等价（通过搜索结果间接验证）
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 4,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);
    let mut attrs = HashMap::new();
    attrs.insert("k".into(), AttrValue::Int(1));
    index.insert(1, vec![0.0, 0.0], attrs);

    let r1 = index.search(&[0.0, 0.0], 10, &[f1]);
    let r2 = index.search(&[0.0, 0.0], 10, &[f2]);
    assert_eq!(r1.len(), r2.len());
}

/// 测试 Ivf2Stats Debug 与 Clone。
#[test]
fn ivf2_stats_clone_and_debug() {
    let config = Ivf2Config {
        dim: 2,
        nlist: 4,
        nprobe: 2,
        metric: DistanceMetric::L2,
    };
    let mut index = Ivf2Index::new(config);
    index.insert(1, vec![0.0, 0.0], HashMap::new());

    let s1 = index.stats();
    let s2 = s1.clone();
    assert_eq!(s1.vector_count, s2.vector_count);
    assert_eq!(s1.cluster_count, s2.cluster_count);
    let _ = format!("{:?}", s1);
}

/// 测试 Ivf2Config Clone 与 Debug。
#[test]
fn ivf2_config_clone_and_debug() {
    let c1 = Ivf2Config::default();
    let c2 = c1.clone();
    assert_eq!(c1.dim, c2.dim);
    assert_eq!(c1.nlist, c2.nlist);
    let _ = format!("{:?}", c1);
}
