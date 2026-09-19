//! plan51 §四 simd-json 选型 benchmark（数据定阈值，不拍脑袋）。
//!
//! 五档 body（512B / 4KB / 64KB / 1MB / 8MB）× 两解析器（serde_json vs
//! simd-json::serde::from_slice），每档预热后多次迭代取中位延迟。
//! body 形态模拟真实 DSQP bulk_insert：10 列宽行（int/float/bool/string 混合）。
//! 运行：`cargo test -p pks-mcp --lib --features datafusion-integration simd_json_bench -- --nocapture --ignored`
//! （--ignored：长时基准不进常规回归）。

use std::time::Instant;

/// 构造 n 行 × 10 列的 DSQP bulk_insert JSON body
fn make_bulk_body(rows: usize) -> String {
    let mut items = String::with_capacity(rows * 160);
    items.push_str(r#"{"operation":"bulk_insert","table":"bench_t","data":["#);
    for i in 0..rows {
        if i > 0 {
            items.push(',');
        }
        items.push_str(&format!(
            r#"{{"id":{i},"name":"row-{i}","score":{i}.5,"active":{},"tag":"t{}","qty":{i},"price":{}.25,"ok":{},"cat":"c{}","memo":"m{i}-tail"}}"#,
            i % 2 == 0,
            i % 7,
            i,
            i % 3 == 0,
            i % 5
        ));
    }
    items.push_str("]}");
    items
}

fn median(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

#[test]
#[ignore = "plan51 长时基准（手动跑）"]
fn simd_json_bench_five_tiers() {
    let tiers: &[(&str, usize)] = &[
        ("~512B", 1),
        ("~4KB", 12),
        ("~64KB", 220),
        ("~1MB", 3400),
        ("~8MB", 27000),
    ];
    println!(
        "{:>8} {:>10} {:>14} {:>14} {:>8}",
        "tier", "bytes", "serde_json", "simd-json", "speedup"
    );
    for (label, rows) in tiers {
        let body = make_bulk_body(*rows);
        let bytes = body.len();
        // simd-json 需要 &mut buffer（拷贝一次，计入真实成本）
        let mut buf = body.clone().into_bytes();

        // serde_json：预热 3 + 迭代 30
        for _ in 0..3 {
            let _: serde_json::Value = serde_json::from_str(&body).unwrap();
        }
        let mut t_serde = Vec::new();
        for _ in 0..30 {
            let t = Instant::now();
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            t_serde.push(t.elapsed().as_micros());
            std::hint::black_box(&v);
        }

        // simd-json：同规格
        for _ in 0..3 {
            let mut b = buf.clone();
            let _: serde_json::Value = simd_json::serde::from_slice(&mut b).unwrap();
        }
        let mut t_simd = Vec::new();
        for _ in 0..30 {
            let t = Instant::now();
            let mut b = buf.clone();
            let v: serde_json::Value = simd_json::serde::from_slice(&mut b).unwrap();
            t_simd.push(t.elapsed().as_micros());
            std::hint::black_box(&v);
        }

        let ms = median(t_serde);
        let mi = median(t_simd);
        let speedup = ms as f64 / mi.max(1) as f64;
        println!(
            "{:>8} {:>10} {:>10}µs {:>12}µs {:>7}x",
            label, bytes, ms, mi, format!("{:.2}", speedup)
        );
    }
}
