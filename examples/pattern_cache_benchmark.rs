//! 模式缓存性能基准测试示例
//!
//! 运行方式: cargo run --example pattern_cache_benchmark

use std::collections::HashMap;
use std::time::Instant;

/// 模拟 SQL 查询模式提取
fn extract_sql_pattern(sql: &str) -> String {
    let mut result = sql.to_string();
    let mut chars = result.chars().peekable();
    let mut output = String::new();
    let mut in_string = false;
    let mut string_char = ' ';

    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                if in_string && c == string_char {
                    in_string = false;
                    output.push(c);
                } else if !in_string {
                    in_string = true;
                    string_char = c;
                    output.push(c);
                } else {
                    output.push(c);
                }
            }
            '0'..='9' if !in_string => {
                output.push('?');
                while chars.peek().map(|&ch| ch.is_ascii_digit()).unwrap_or(false) {
                    chars.next();
                }
            }
            _ if in_string => {
                output.push(c);
            }
            _ => {
                output.push(c);
            }
        }
    }

    output.to_lowercase()
}

/// 模拟 DSQP 模式指纹生成
fn generate_dsqp_fingerprint(
    operation: &str,
    table: &str,
    filters: &HashMap<String, String>,
) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    operation.hash(&mut hasher);
    table.hash(&mut hasher);

    // 只对过滤器键进行哈希，忽略值
    for key in filters.keys() {
        key.hash(&mut hasher);
    }

    format!("{}-{}-{:x}", operation, table, hasher.finish())
}

/// 性能测试：SQL 模式缓存
fn benchmark_sql_pattern_cache() {
    println!("\n=== SQL 模式缓存性能测试 ===\n");

    let test_queries = vec![
        "SELECT * FROM users WHERE age > 25",
        "SELECT * FROM users WHERE age > 30",
        "SELECT * FROM users WHERE age > 35",
        "SELECT * FROM users WHERE age > 40",
        "SELECT * FROM users WHERE age > 45",
        "SELECT * FROM users WHERE city = '北京'",
        "SELECT * FROM users WHERE city = '上海'",
        "SELECT * FROM users WHERE city = '深圳'",
        "SELECT * FROM orders WHERE total > 1000",
        "SELECT * FROM orders WHERE total > 2000",
    ];

    let iterations = 1000;

    // 测试1: 无缓存（每次都解析）
    let start = Instant::now();
    for _ in 0..iterations {
        for query in &test_queries {
            let _ = extract_sql_pattern(query);
        }
    }
    let no_cache_time = start.elapsed();

    // 测试2: 有缓存（第一次解析，后续命中）
    let start = Instant::now();
    let mut cache: HashMap<String, String> = HashMap::new();
    for _ in 0..iterations {
        for query in &test_queries {
            let pattern = cache.get(*query).cloned().unwrap_or_else(|| {
                let p = extract_sql_pattern(query);
                cache.insert(query.to_string(), p.clone());
                p
            });
            let _ = pattern; // 使用缓存的模式
        }
    }
    let with_cache_time = start.elapsed();

    // 计算缓存命中率
    let cache_hits = iterations * test_queries.len() - cache.len(); // 第一次miss，后续hit
    let cache_hit_ratio = cache_hits as f64 / (iterations * test_queries.len()) as f64;

    println!("查询数量: {}", test_queries.len());
    println!("迭代次数: {}", iterations);
    println!("总查询数: {}", iterations * test_queries.len());
    println!();
    println!("无缓存时间: {:?}", no_cache_time);
    println!("有缓存时间: {:?}", with_cache_time);
    println!("时间节省: {:?}", no_cache_time - with_cache_time);
    println!(
        "性能提升: {:.2}%",
        (no_cache_time.as_secs_f64() - with_cache_time.as_secs_f64()) / no_cache_time.as_secs_f64()
            * 100.0
    );
    println!("缓存命中率: {:.2}%", cache_hit_ratio * 100.0);
    println!("缓存条目数: {}", cache.len());

    // 验证模式分组
    println!("\n模式分组:");
    let mut pattern_groups: HashMap<String, Vec<String>> = HashMap::new();
    for query in &test_queries {
        let pattern = extract_sql_pattern(query);
        pattern_groups
            .entry(pattern)
            .or_default()
            .push(query.to_string());
    }

    for (pattern, queries) in pattern_groups {
        println!("  模式: {}", pattern);
        println!("    查询数: {}", queries.len());
        for q in queries {
            println!("      - {}", q);
        }
    }
}

/// 性能测试：DSQP 模式缓存
fn benchmark_dsqp_pattern_cache() {
    println!("\n=== DSQP 模式缓存性能测试 ===\n");

    let test_requests = vec![
        (
            "query",
            "users",
            vec![("age".to_string(), ">25".to_string())],
        ),
        (
            "query",
            "users",
            vec![("age".to_string(), ">30".to_string())],
        ),
        (
            "query",
            "users",
            vec![("age".to_string(), ">35".to_string())],
        ),
        (
            "query",
            "users",
            vec![("city".to_string(), "北京".to_string())],
        ),
        (
            "query",
            "users",
            vec![("city".to_string(), "上海".to_string())],
        ),
        (
            "query",
            "orders",
            vec![("total".to_string(), ">1000".to_string())],
        ),
        (
            "query",
            "orders",
            vec![("total".to_string(), ">2000".to_string())],
        ),
    ];

    let iterations = 1000;

    // 测试1: 无缓存
    let start = Instant::now();
    for _ in 0..iterations {
        for (op, table, filters) in &test_requests {
            let filter_map: HashMap<String, String> = filters.iter().cloned().collect();
            let _ = generate_dsqp_fingerprint(op, table, &filter_map);
        }
    }
    let no_cache_time = start.elapsed();

    // 测试2: 有缓存
    let start = Instant::now();
    let mut cache = HashMap::new();
    for _ in 0..iterations {
        for (op, table, filters) in &test_requests {
            let filter_map: HashMap<String, String> = filters.iter().cloned().collect();
            let key = format!("{}-{}", op, table); // 简化key
            let fp = cache.get(&key).cloned().unwrap_or_else(|| {
                let fp = generate_dsqp_fingerprint(op, table, &filter_map);
                cache.insert(key, fp.clone());
                fp
            });
            let _ = fp;
        }
    }
    let with_cache_time = start.elapsed();

    println!("请求数量: {}", test_requests.len());
    println!("迭代次数: {}", iterations);
    println!("总请求数: {}", iterations * test_requests.len());
    println!();
    println!("无缓存时间: {:?}", no_cache_time);
    println!("有缓存时间: {:?}", with_cache_time);
    println!("时间节省: {:?}", no_cache_time - with_cache_time);
    println!(
        "性能提升: {:.2}%",
        (no_cache_time.as_secs_f64() - with_cache_time.as_secs_f64()) / no_cache_time.as_secs_f64()
            * 100.0
    );

    // 验证指纹分组
    println!("\n指纹分组:");
    let mut fp_groups: HashMap<String, Vec<String>> = HashMap::new();
    for (op, table, filters) in &test_requests {
        let filter_map: HashMap<String, String> = filters.iter().cloned().collect();
        let fp = generate_dsqp_fingerprint(op, table, &filter_map);
        let desc = format!(
            "{}-{}-{}",
            op,
            table,
            filters
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
        fp_groups.entry(fp).or_default().push(desc);
    }

    for (fp, requests) in fp_groups {
        println!("  指纹: {}", fp);
        println!("    请求数: {}", requests.len());
        for req in requests {
            println!("      - {}", req);
        }
    }
}

/// 综合性能测试
fn benchmark_overall_performance() {
    println!("\n=== 综合性能测试 ===\n");

    // 模拟不同负载模式
    let scenarios = vec![
        ("高频参数化查询", 100, 5), // 100个查询，5种模式
        ("中频混合查询", 50, 20),   // 50个查询，20种模式
        ("低频唯一查询", 10, 50),   // 10个查询，50种模式
    ];

    for (name, total_queries, unique_patterns) in scenarios {
        println!("场景: {}", name);
        println!("  总查询数: {}", total_queries);
        println!("  唯一模式数: {}", unique_patterns);

        let pattern_reuse = total_queries as f64 / unique_patterns as f64;
        let hit_ratio = 1.0 - (1.0 / pattern_reuse);

        println!("  模式重用率: {:.2}", pattern_reuse);
        println!("  预期缓存命中率: {:.2}%", hit_ratio * 100.0);

        // 估算性能提升
        let parsing_overhead = 3.0; // ms (假设解析+优化开销)
        let execution_time = 10.0; // ms (假设执行时间)

        let no_cache_avg = parsing_overhead + execution_time;
        let with_cache_avg = if hit_ratio > 0.0 {
            (parsing_overhead * (1.0 - hit_ratio)) + execution_time
        } else {
            no_cache_avg
        };

        let improvement = (no_cache_avg - with_cache_avg) / no_cache_avg * 100.0;

        println!("  无缓存平均延迟: {:.2} ms", no_cache_avg);
        println!("  有缓存平均延迟: {:.2} ms", with_cache_avg);
        println!("  性能提升: {:.2}%", improvement);
        println!();
    }
}

fn main() {
    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║       PKS-DB 模式缓存性能基准测试                         ║");
    println!("╚════════════════════════════════════════════════════════════╝");

    benchmark_sql_pattern_cache();
    benchmark_dsqp_pattern_cache();
    benchmark_overall_performance();

    println!("\n╔════════════════════════════════════════════════════════════╗");
    println!("║                  测试完成                                   ║");
    println!("╚════════════════════════════════════════════════════════════╝");
}
