/// Arc<str> vs String 性能基准测试
///
/// 目标：验证在filter_id典型场景（36字符UUID）下，
/// Arc<str>是否真的比String性能更好。
///
/// 测试维度：
/// 1. 创建性能 - 从&str创建
/// 2. 克隆性能 - 多次克隆操作
/// 3. 比较性能 - 相等性比较
/// 4. 内存占用 - 堆分配vs栈分配
/// 5. 序列化/反序列化 - serde性能

use criterion::{black_box, criterion_group, criterion_main, Criterion, BenchmarkId, Throughput};
use std::sync::Arc;
use std::mem;

/// 典型的filter_id长度（UUID格式）
const UUID_LENGTH: usize = 36;

/// 生成典型的filter_id（UUID格式）
fn generate_uuid() -> String {
    "123e4567-e89b-12d3-a456-426614174000".to_string()
}

/// 生成短字符串（测试栈分配场景）
fn generate_short_string() -> String {
    "short".to_string()
}

/// 生成长字符串（测试堆分配场景）
fn generate_long_string() -> String {
    format!("{}_very_long_string_with_much_content_for_heap_allocation", "x".repeat(50))
}

// ----------------------------------------------------------------------------
// 基准测试组 1：创建性能
// ----------------------------------------------------------------------------

fn bench_string_creation(c: &mut Criterion) {
    let mut group = c.benchmark_group("string_creation");

    // 测试不同长度字符串的创建性能
    for length in [5, 36, 100].iter() {
        let input = if *length == 5 {
            generate_short_string()
        } else if *length == 36 {
            generate_uuid()
        } else {
            generate_long_string()
        };

        group.throughput(Throughput::Bytes(input.len() as u64));

        group.bench_with_input(BenchmarkId::new("String", input.len()), &input, |b, s| {
            b.iter(|| {
                let s: String = black_box(s.clone());
                black_box(s)
            })
        });

        group.bench_with_input(BenchmarkId::new("Arc_str", input.len()), &input, |b, s| {
            b.iter(|| {
                let arc: Arc<str> = black_box(s.as_str().into());
                black_box(arc)
            })
        });
    }

    group.finish();
}

// ----------------------------------------------------------------------------
// 基准测试组 2：克隆性能
// ----------------------------------------------------------------------------

fn bench_clone_performance(c: &mut Criterion) {
    let mut group = c.benchmark_group("clone_performance");

    // UUID场景（最典型的filter_id场景）
    let uuid = generate_uuid();
    let string_uuid: String = uuid.clone();
    let arc_uuid: Arc<str> = uuid.as_str().into();

    group.bench_function("String_clone_36_bytes", |b| {
        b.iter(|| {
            let cloned = black_box(string_uuid.clone());
            black_box(cloned)
        })
    });

    group.bench_function("Arc_str_clone_36_bytes", |b| {
        b.iter(|| {
            let cloned = black_box(arc_uuid.clone());
            black_box(cloned)
        })
    });

    // 短字符串场景（栈分配）
    let short = generate_short_string();
    let string_short: String = short.clone();
    let arc_short: Arc<str> = short.as_str().into();

    group.bench_function("String_clone_5_bytes", |b| {
        b.iter(|| {
            let cloned = black_box(string_short.clone());
            black_box(cloned)
        })
    });

    group.bench_function("Arc_str_clone_5_bytes", |b| {
        b.iter(|| {
            let cloned = black_box(arc_short.clone());
            black_box(cloned)
        })
    });

    group.finish();
}

// ----------------------------------------------------------------------------
// 基准测试组 3：比较性能
// ----------------------------------------------------------------------------

fn bench_comparison_performance(c: &mut Criterion) {
    let mut group = c.benchmark_group("comparison_performance");

    let uuid = generate_uuid();
    let string1: String = uuid.clone();
    let string2: String = uuid.clone();
    let arc1: Arc<str> = uuid.as_str().into();
    let arc2: Arc<str> = uuid.as_str().into();

    group.bench_function("String_eq_comparison", |b| {
        b.iter(|| {
            let result = black_box(string1 == string2);
            black_box(result)
        })
    });

    group.bench_function("Arc_str_eq_comparison", |b| {
        b.iter(|| {
            let result = black_box(arc1 == arc2);
            black_box(result)
        })
    });

    // 测试不相等比较（更接近真实场景）
    let uuid2 = "123e4567-e89b-12d3-a456-426614174001".to_string();
    let string3: String = uuid2.clone();
    let arc3: Arc<str> = uuid2.as_str().into();

    group.bench_function("String_ne_comparison", |b| {
        b.iter(|| {
            let result = black_box(string1 != string3);
            black_box(result)
        })
    });

    group.bench_function("Arc_str_ne_comparison", |b| {
        b.iter(|| {
            let result = black_box(arc1 != arc3);
            black_box(result)
        })
    });

    group.finish();
}

// ----------------------------------------------------------------------------
// 基准测试组 4：内存占用分析
// ----------------------------------------------------------------------------

fn analyze_memory_usage() {
    println!("\n=== 内存占用分析 ===\n");

    // String内存占用
    let uuid = generate_uuid();
    let string_uuid: String = uuid.clone();
    let string_size = mem::size_of_val(&string_uuid);
    println!("String (36字节UUID): {}", string_size);
    println!("  - 结构体大小: {}", mem::size_of::<String>());
    println!("  - 堆分配: {}", string_uuid.len());
    println!("  - 总计: {} (栈16字节 + 堆36字节 + 对齐)", string_size);

    // Arc<str>内存占用
    let arc_uuid: Arc<str> = uuid.as_str().into();
    let arc_size = mem::size_of_val(&arc_uuid);
    println!("Arc<str> (36字节UUID): {}", arc_size);
    println!("  - 结构体大小: {}", mem::size_of::<Arc<str>>());
    println!("  - 堆分配: {}", arc_uuid.len() + 8); // 字符串 + 引用计数
    println!("  - 总计: {} (栈8字节 + 堆44字节)", arc_size);

    // 短字符串场景
    let short = generate_short_string();
    let string_short: String = short.clone();
    let arc_short: Arc<str> = short.as_str().into();

    println!("\n短字符串场景 (5字节):");
    println!("String: {}", mem::size_of_val(&string_short));
    println!("Arc<str>: {}", mem::size_of_val(&arc_short));

    // Clone内存消耗
    println!("\n=== Clone操作内存消耗 ===");
    println!("String.clone(): 拷贝栈上数据 + 堆分配");
    println!("Arc<str>.clone(): 只拷贝栈指针 (8字节)");
}

// ----------------------------------------------------------------------------
// 基准测试组 5：真实场景模拟
// ----------------------------------------------------------------------------

fn bench_realistic_filter_id_scenario(c: &mut Criterion) {
    let mut group = c.benchmark_group("realistic_filter_scenario");

    // 模拟filter_id的使用模式：
    // 1. 从请求解析创建
    // 2. 多次克隆传递
    // 3. 与缓存键比较
    // 4. 序列化到响应

    let filter_id_str = "123e4567-e89b-12d3-a456-426614174000";

    // String版本
    group.bench_function("String_full_workflow", |b| {
        b.iter(|| {
            // 1. 创建
            let filter_id: String = filter_id_str.to_string();

            // 2. 克隆多次（模拟传递）
            let clone1 = filter_id.clone();
            let clone2 = filter_id.clone();

            // 3. 比较（模拟缓存查找）
            let cache_key = "123e4567-e89b-12d3-a456-426614174000";
            let is_match = filter_id == cache_key;

            // 4. 序列化（模拟响应）
            let serialized = serde_json::to_string(&filter_id).unwrap();

            black_box((clone1, clone2, is_match, serialized))
        })
    });

    // Arc<str>版本
    group.bench_function("Arc_str_full_workflow", |b| {
        b.iter(|| {
            // 1. 创建
            let filter_id: Arc<str> = filter_id_str.into();

            // 2. 克隆多次（模拟传递）
            let clone1 = filter_id.clone();
            let clone2 = filter_id.clone();

            // 3. 比较（模拟缓存查找）
            let cache_key: Arc<str> = "123e4567-e89b-12d3-a456-426614174000".into();
            let is_match = filter_id == cache_key;

            // 4. 序列化（模拟响应）
            let serialized = serde_json::to_string(&filter_id).unwrap();

            black_box((clone1, clone2, is_match, serialized))
        })
    });

    group.finish();
}

// ----------------------------------------------------------------------------
// 主函数
// ----------------------------------------------------------------------------

criterion_group!(
    benches,
    bench_string_creation,
    bench_clone_performance,
    bench_comparison_performance,
    bench_realistic_filter_id_scenario
);

criterion_main!(benches);

// 在测试中包含内存分析
#[cfg(test)]
mod memory_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_memory_analysis() {
        analyze_memory_usage();

        // 验证基本假设
        let uuid = generate_uuid();

        // String应该小于Arc<str>（对于短字符串）
        let string_size = mem::size_of::<String>();
        let arc_size = mem::size_of::<Arc<str>>();

        println!("\n基本类型大小对比:");
        println!("String: {} 字节", string_size);
        println!("Arc<str>: {} 字节", arc_size);

        // Arc<str>的栈占用应该更小（只有指针）
        assert!(arc_size < string_size, "Arc<str>栈占用应该小于String");
    }

    #[test]
    fn test_arc_vs_string_tradeoffs() {
        let uuid = generate_uuid();

        // 测试克隆性能
        let string_uuid: String = uuid.clone();
        let arc_uuid: Arc<str> = uuid.as_str().into();

        let start = std::time::Instant::now();
        for _ in 0..1000 {
            let _ = string_uuid.clone();
        }
        let string_clone_time = start.elapsed();

        let start = std::time::Instant::now();
        for _ in 0..1000 {
            let _ = arc_uuid.clone();
        }
        let arc_clone_time = start.elapsed();

        println!("\n1000次克隆性能对比:");
        println!("String: {:?}", string_clone_time);
        println!("Arc<str>: {:?}", arc_clone_time);

        // Arc<str>克隆应该更快（只复制指针）
        assert!(arc_clone_time < string_clone_time, "Arc<str>克隆应该比String快");
    }
}