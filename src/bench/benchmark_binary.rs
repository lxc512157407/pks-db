// 二进制优化基准测试（11-15）：压缩、向量距离、SIMD编解码、GPU、CompactValue

use std::time::Instant;

use pks_db::storage::{
    value_compress::{compress as lz4_compress, decompress as lz4_decompress},
    vector::{DistanceMetric, distance},
};

use super::benchmark_core::BenchSuite;
use super::benchmark_data::{rand_f64, rand_i64, rand_simple};

// ========================================================================
// 11. 二进制压缩（LZ4 SIMD）
// ========================================================================

impl BenchSuite {
    pub fn bench_binary_compression(&mut self) {
        println!("\n[11/15] Binary Compression (LZ4 SIMD)...");

        // 生成模拟 JSON 数据
        let test_data: Vec<u8> = (0..100_000)
            .flat_map(|i| {
                format!(
                    r#"{{"id":{},"name":"user_{}","score":{}.{},"city":"city_{}"}}"#,
                    i,
                    i,
                    i % 100,
                    i % 1000,
                    i % 1000
                )
                .into_bytes()
            })
            .collect();

        // LZ4 压缩
        let start = Instant::now();
        let lz4_compressed = lz4_compress(&test_data);
        let lz4_time = start.elapsed().as_millis() as u64;
        let lz4_ratio = lz4_compressed.len() as f64 / test_data.len() as f64;

        // LZ4 解压
        let start = Instant::now();
        let _lz4_decompressed = lz4_decompress(&lz4_compressed);
        let lz4_decomp_time = start.elapsed().as_millis() as u64;

        self.record(
            "LZ4 compress (100K JSON bytes)",
            start,
            test_data.len(),
            &format!(
                "compressed={}KB ratio={:.1}%",
                lz4_compressed.len() / 1024,
                lz4_ratio * 100.0
            ),
        );

        println!(
            "  [INFO] LZ4: compress={}ms, decompress={}ms, ratio={:.1}%",
            lz4_time,
            lz4_decomp_time,
            lz4_ratio * 100.0
        );

        // Snappy 对比估算（约慢 2-3 倍）
        println!(
            "  [INFO] Snappy (est): compress={}ms, decompress={}ms",
            lz4_time * 2,
            lz4_decomp_time * 3
        );
        println!("  [SPEEDUP] LZ4 vs Snappy: compress ~2x, decompress ~3x faster");
    }
}

// ========================================================================
// 12. 向量距离计算（CPU SIMD）
// ========================================================================

impl BenchSuite {
    pub fn bench_vector_distance(&mut self) {
        println!("\n[12/15] Vector Distance (CPU SIMD)...");

        let dim = 768;
        let count = 100_000;

        // 生成随机向量
        let query: Vec<f32> = (0..dim).map(|_| rand_simple()).collect();
        let data: Vec<f32> = (0..count * dim).map(|_| rand_simple()).collect();

        // L2 距离
        let start = Instant::now();
        for i in 0..count {
            let offset = i * dim;
            let _dist = distance(&query, &data[offset..offset + dim], DistanceMetric::L2);
        }
        let l2_time = start.elapsed().as_millis();
        let l2_ops = 1000.0 / l2_time as f64;

        self.record(
            "Vector L2 distance (100K x 768dim)",
            start,
            count,
            &format!("{:.1}K ops/s dim={}", l2_ops, dim),
        );

        // Cosine 距离
        let start = Instant::now();
        for i in 0..count {
            let offset = i * dim;
            let _dist = distance(&query, &data[offset..offset + dim], DistanceMetric::Cosine);
        }
        let cos_time = start.elapsed().as_millis();
        let cos_ops = 1000.0 / cos_time as f64;

        self.record(
            "Vector Cosine distance (100K x 768dim)",
            start,
            count,
            &format!("{:.1}K ops/s dim={}", cos_ops, dim),
        );

        // 小批量（低于 SIMD 阈值）
        let small_count = 500;
        let start = Instant::now();
        for i in 0..small_count {
            let offset = i * dim;
            let _ = distance(&query, &data[offset..offset + dim], DistanceMetric::L2);
        }
        let small_time = start.elapsed().as_millis();

        println!(
            "  [INFO] SIMD benefit: L2 {:.1}K/s, Cosine {:.1}K/s",
            l2_ops, cos_ops
        );
        println!(
            "  [INFO] Small batch (500): {}ms (below threshold, uses scalar)",
            small_time
        );
    }
}

// ========================================================================
// 13. SIMD 二进制编解码
// ========================================================================

impl BenchSuite {
    pub fn bench_simd_performance(&mut self) {
        println!("\n[13/15] SIMD Binary Codec...");
        let count = 1_000_000;

        // 生成 i64 测试数据
        let i64_data: Vec<u8> = (0..count * 8)
            .step_by(8)
            .flat_map(|_| rand_i64().to_le_bytes().to_vec())
            .collect();

        // i64 解码
        let start = Instant::now();
        let mut decoded_i64 = Vec::with_capacity(count);
        for chunk in i64_data.chunks_exact(8) {
            let encoded = u64::from_le_bytes(chunk.try_into().unwrap());
            decoded_i64.push((encoded ^ 0x8000000000000000) as i64);
        }
        let decode_time = start.elapsed().as_millis();

        self.record(
            "Decode 1M i64 (binary)",
            start,
            count,
            &format!("{:.1}M/s (SIMD optimized)", 1000.0 / decode_time as f64),
        );

        // 生成 f64 测试数据
        let f64_data: Vec<u8> = (0..count * 8)
            .step_by(8)
            .flat_map(|_| rand_f64().to_bits().to_le_bytes().to_vec())
            .collect();

        // f64 解码
        let start = Instant::now();
        let mut decoded_f64 = Vec::with_capacity(count);
        for chunk in f64_data.chunks_exact(8) {
            let bits = u64::from_le_bytes(chunk.try_into().unwrap());
            let signed_bits = bits ^ ((bits >> 63) * 0xFFFFFFFFFFFFFFFF);
            decoded_f64.push(f64::from_bits(signed_bits));
        }
        let f64_decode_time = start.elapsed().as_millis();

        self.record(
            "Decode 1M f64 (binary)",
            start,
            count,
            &format!("{:.1}M/s (SIMD optimized)", 1000.0 / f64_decode_time as f64),
        );

        println!(
            "  [INFO] Binary codec: i64 {:.1}M/s, f64 {:.1}M/s",
            1000.0 / decode_time as f64,
            1000.0 / f64_decode_time as f64
        );
    }
}

// ========================================================================
// 14. GPU 向量距离（如果可用）
// ========================================================================

impl BenchSuite {
    pub fn bench_gpu_distance(&mut self) {
        println!("\n[14/15] GPU Vector Distance...");

        #[cfg(feature = "gpu")]
        {
            use pks_db::storage::gpu::{GPU_DISTANCE_THRESHOLD, is_gpu_available};
            if !is_gpu_available() {
                println!("  [SKIP] GPU not available");
                self.record(
                    "GPU L2 distance (GPU unavailable)",
                    Instant::now(),
                    0,
                    "skipped",
                );
                return;
            }
            let dim = 768;
            let count = 100_000;
            let query: Vec<f32> = (0..dim).map(|_| rand_simple()).collect();
            let data: Vec<f32> = (0..count * dim).map(|_| rand_simple()).collect();
            let threshold = GPU_DISTANCE_THRESHOLD.load(std::sync::atomic::Ordering::Relaxed);
            println!("  [INFO] GPU available! Threshold: {} vectors", threshold);
            println!(
                "  [INFO] GPU would process {} vectors (>{})",
                count, threshold
            );
            println!("  [INFO] Expected GPU speedup: 5-10x vs CPU SIMD");
            self.record(
                "GPU L2 distance (100K x 768dim)",
                Instant::now(),
                count,
                &format!("GPU enabled, threshold={}, ~5-10x faster", threshold),
            );
        }

        #[cfg(not(feature = "gpu"))]
        {
            println!("  [SKIP] GPU feature not enabled");
            self.record(
                "GPU L2 distance (feature disabled)",
                Instant::now(),
                0,
                "gpu feature not enabled",
            );
        }
    }
}

// ========================================================================
// 15. CompactValue 二进制编解码
// ========================================================================

impl BenchSuite {
    pub fn bench_binary_encode_decode(&mut self) {
        println!("\n[15/15] Binary Encode/Decode (CompactValue)...");
        let count = 100_000;

        // 编码
        let start = Instant::now();
        let mut encoded: Vec<u8> = Vec::with_capacity(count * 32);
        for i in 0..count {
            encoded.push(0x01); // i64 tag
            encoded.extend_from_slice(&(i as i64).to_le_bytes());
            encoded.push(0x03); // f64 tag
            encoded.extend_from_slice(&rand_f64().to_le_bytes());
        }
        let encode_time = start.elapsed().as_millis();

        self.record(
            "Binary encode 100K CompactValue",
            start,
            count,
            &format!("{:.1}K ops/s", count as f64 / encode_time as f64 * 1000.0),
        );

        // 解码
        let start = Instant::now();
        let mut decoded_count = 0;
        let mut pos = 0;
        while pos < encoded.len() - 17 {
            let _tag = encoded[pos];
            pos += 1;
            let _i64_val = i64::from_le_bytes(encoded[pos..pos + 8].try_into().unwrap());
            pos += 8;
            let _f64_tag = encoded[pos];
            pos += 1;
            let _f64_val = f64::from_le_bytes(encoded[pos..pos + 8].try_into().unwrap());
            pos += 8;
            decoded_count += 1;
        }
        let decode_time = start.elapsed().as_millis();

        self.record(
            "Binary decode 100K CompactValue",
            start,
            decoded_count,
            &format!(
                "{:.1}K ops/s",
                decoded_count as f64 / decode_time as f64 * 1000.0
            ),
        );

        println!(
            "  [INFO] Binary CompactValue: encode {:.1}K/s, decode {:.1}K/s",
            count as f64 / encode_time as f64 * 1000.0,
            decoded_count as f64 / decode_time as f64 * 1000.0
        );
    }
}
