//! 智能缓存演示示例
//!
//! 展示：
//! 1. 智能缓存预热
//! 2. 动态 TTL 调整
//! 3. 容量自适应调整

use std::collections::HashMap;
use std::time::Duration;
use pks_db::cache::intelligent::{
    IntelligentCacheManager, IntelligentCacheConfig,
    // QueryNormalizer, PatternExtractor,  // 私有模块，已注释
};

/// 模拟查询工作负载
struct QueryWorkload {
    queries: Vec<(String, String, HashMap<String, String>)>,
}

impl QueryWorkload {
    /// 创建高频参数化查询负载
    fn high_frequency_parameterized() -> Self {
        let mut queries = Vec::new();

        // 高频：用户查询（不同用户ID）
        for user_id in 1..=100 {
            let mut filters = HashMap::new();
            filters.insert("user_id".to_string(), user_id.to_string());

            queries.push((
                "query".to_string(),
                "users".to_string(),
                filters.clone(),
            ));
        }

        Self { queries }
    }

    /// 创建中频混合查询负载
    fn medium_frequency_mixed() -> Self {
        let mut queries = Vec::new();

        // 中频：订单查询（不同状态）
        for status in vec!["pending", "completed", "cancelled", "refunded"] {
            for _ in 0..5 {
                let mut filters = HashMap::new();
                filters.insert("status".to_string(), status.to_string());

                queries.push((
                    "query".to_string(),
                    "orders".to_string(),
                    filters.clone(),
                ));
            }
        }

        Self { queries }
    }

    /// 创建低频唯一查询负载
    fn low_frequency_unique() -> Self {
        let mut queries = Vec::new();

        // 低频：每个查询都不同
        for i in 1..=50 {
            let mut filters = HashMap::new();
            filters.insert(format!("field_{}", i), format!("value_{}", i));

            queries.push((
                "query".to_string(),
                "unique_table".to_string(),
                filters.clone(),
            ));
        }

        Self { queries }
    }
}

/// 演示智能缓存预热
fn demonstrate_intelligent_warmup() {
    println!("\n=== 智能缓存预热演示 ===\n");

    let config = IntelligentCacheConfig {
        base_ttl_secs: 300,
        warmup_threshold: 0.3, // 30%命中率触发预热
        ..Default::default()
    };

    let manager = IntelligentCacheManager::new(config);

    // 模拟查询负载
    let workload = QueryWorkload::high_frequency_parameterized();

    println!("运行查询负载: {} 个查询", workload.queries.len());

    for (operation, table, filters) in &workload.queries {
        // QueryNormalizer and PatternExtractor are not available - using raw query as pattern
        // let normalized = QueryNormalizer::normalize_dsqp(operation, table, filters);
        // let pattern = PatternExtractor::extract_pattern(&normalized);
        let pattern = format!("{}:{}:{}", operation, table, filters.len());

        // 模拟缓存访问（随机命中/未命中）
        let hit = rand::random::<f64>() > 0.5; // 50%命中率
        manager.record_access(&pattern, hit);
    }

    // 获取统计信息
    let stats = manager.overall_stats();
    println!("初始统计:");
    println!("  总访问: {}", stats.total_accesses);
    println!("  总命中: {}", stats.total_hits);
    println!("  命中率: {:.1}%", stats.hit_ratio * 100.0);
    println!("  活跃模式: {}", stats.active_patterns);

    // 触发智能预热
    manager.intelligent_warmup(vec![]);

    println!("\n预热完成！");
}

/// 演示动态 TTL 调整
fn demonstrate_dynamic_ttl_adjustment() {
    println!("\n=== 动态 TTL 调整演示 ===\n");

    let config = IntelligentCacheConfig::default();
    let manager = IntelligentCacheManager::new(config.clone());

    println!("初始 TTL: {}s", manager.current_ttl());

    // 模拟高命中率场景（70%+）
    println!("\n场景1: 高命中率（80%）");
    for _ in 0..100 {
        let hit = rand::random::<f64>() < 0.8;
        manager.record_access("high_hit_pattern", hit);
    }

    manager.adjust_ttl_dynamically();
    let high_hit_ttl = manager.current_ttl();
    println!("调整后 TTL: {}s (增加)", high_hit_ttl);
    assert!(high_hit_ttl > config.base_ttl_secs);

    // 模拟低命中率场景（<30%）
    println!("\n场景2: 低命中率（20%）");
    for _ in 0..100 {
        let hit = rand::random::<f64>() < 0.2;
        manager.record_access("low_hit_pattern", hit);
    }

    manager.adjust_ttl_dynamically();
    let low_hit_ttl = manager.current_ttl();
    println!("调整后 TTL: {}s (减少)", low_hit_ttl);
    assert!(low_hit_ttl < high_hit_ttl);
}

/// 演示容量自适应调整
fn demonstrate_capacity_adaptation() {
    println!("\n=== 容量自适应调整演示 ===\n");

    let config = IntelligentCacheConfig {
        base_capacity: 100,
        max_capacity: 1000,
        ..Default::default()
    };

    let manager = IntelligentCacheManager::new(config.clone());

    println!("初始容量: {}", manager.current_capacity());

    // 模拟活跃模式增长
    println!("\n场景1: 活跃模式增长");
    for i in 0..150 {
        let pattern = format!("active_pattern_{}", i);
        for _ in 0..20 { // 每个模式访问20次
            manager.record_access(&pattern, true);
        }
    }

    manager.adjust_capacity_dynamically();
    let increased_capacity = manager.current_capacity();
    println!("调整后容量: {} (增加)", increased_capacity);
    assert!(increased_capacity > config.base_capacity);

    // 模拟活跃模式减少
    println!("\n场景2: 活跃模式减少");
    for i in 50..150 {
        let pattern = format!("active_pattern_{}", i);
        // 只保留前50个活跃模式
    }

    manager.adjust_capacity_dynamically();
    let decreased_capacity = manager.current_capacity();
    println!("调整后容量: {} (可能减少)", decreased_capacity);
}

/// 演示热门模式分析
fn demonstrate_top_patterns_analysis() {
    println!("\n=== 热门模式分析演示 ===\n");

    let manager = IntelligentCacheManager::new(IntelligentCacheConfig::default());

    // 模拟不同频率的查询模式
    let patterns = vec![
        ("users_query", 1000),    // 超高频
        ("orders_query", 500),     // 高频
        ("products_query", 200),  // 中频
        ("logs_query", 100),      // 低频
        ("analytics_query", 50),  // 极低频
    ];

    for (pattern, access_count) in patterns {
        for _ in 0..access_count {
            let hit = rand::random::<f64() > 0.3; // 70%命中率
            manager.record_access(pattern, hit);
        }
    }

    println!("热门模式 TOP 5:");
    let top_patterns = manager.top_patterns(5);

    for (i, ranking) in top_patterns.iter().enumerate() {
        println!("  {}. {} - 访问: {}, 命中: {:.1}%",
            i + 1,
            ranking.pattern,
            ranking.access_count,
            ranking.hit_ratio * 100.0
        );
    }

    let stats = manager.overall_stats();
    println!("\n总体统计:");
    println!("  总访问: {}", stats.total_accesses);
    println!("  总命中: {}", stats.total_hits);
    println!("  命中率: {:.1}%", stats.hit_ratio * 100.0);
    println!("  活跃模式: {}", stats.active_patterns);
    println!("  当前TTL: {}s", stats.current_ttl);
    println!("  当前容量: {}", stats.current_capacity);
}

/// 综合演示
fn main() {
    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║     PKS-DB 智能缓存管理演示                                ║");
    println!("╚════════════════════════════════════════════════════════════╝");

    demonstrate_intelligent_warmup();
    demonstrate_dynamic_ttl_adjustment();
    demonstrate_capacity_adaptation();
    demonstrate_top_patterns_analysis();

    println!("\n╔════════════════════════════════════════════════════════════╗");
    println!("║                  演示完成                                    ║");
    println!("╚════════════════════════════════════════════════════════════╝");
}
