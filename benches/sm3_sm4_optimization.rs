// SM3/SM4 性能基准测试（Plan 21 优化验证）
//
// 测试不同实现配置下的性能：
// - SM3: 常量表优化 vs 原始实现
// - SM4: bitsliced / table-sbox / AES-NI 三种实现对比
//
// 运行方式：
// cargo bench --bench sm3_sm4_optimization --features manual-bench
//
// 不同 SM4 实现测试：
// cargo bench --bench sm3_sm4_optimization --features manual-bench --  # bitsliced（默认）
// cargo bench --bench sm3_sm4_optimization --features "manual-bench,sm4-table-sbox" --  # 查表 S-box
// cargo bench --bench sm3_sm4_optimization --features "manual-bench,sm4-table-sbox,sm4-avx2" --  # AVX2 gather

use criterion::{black_box, criterion_group, criterion_main, Criterion, BenchmarkId};
use pks_db::crypto::sm3::Sm3Hash;
use pks_db::crypto::sm4::Sm4Cipher;

// ============================================================================
// SM3 基准测试
// ============================================================================

fn sm3_single_hash(c: &mut Criterion) {
    let data = b"abcdefghijklmnopqrstuvwxyz012345"; // 32 字节
    c.bench_function("SM3 单次哈希（32字节）", |b| {
        b.iter(|| Sm3Hash::hash(black_box(data)))
    });
}

fn sm3_stream_hash(c: &mut Criterion) {
    let data = b"The quick brown fox jumps over the lazy dog"; // 43 字节
    c.bench_function("SM3 流式哈希（43字节）", |b| {
        b.iter(|| {
            let mut hasher = Sm3Hash::new();
            hasher.update(black_box(data));
            hasher.finalize()
        })
    });
}

fn sm3_batch_hash(c: &mut Criterion) {
    let messages: Vec<&[u8]> = vec![
        b"message1",
        b"message2_with_longer_content",
        b"msg3",
        b"fourth_test_message",
        b"fifth test message here",
    ];

    c.bench_function("SM3 批量哈希（5条消息）", |b| {
        b.iter(|| Sm3Hash::batch_hash(black_box(&messages)))
    });
}

fn sm3_large_hash(c: &mut Criterion) {
    let large_data = vec![0u8; 1024]; // 1KB 数据
    c.bench_function("SM3 大数据哈希（1KB）", |b| {
        b.iter(|| Sm3Hash::hash(black_box(&large_data)))
    });
}

// ============================================================================
// SM4 基准测试
// ============================================================================

fn sm4_key_expansion(c: &mut Criterion) {
    let key = [0x42u8; 16];
    c.bench_function("SM4 密钥扩展", |b| {
        b.iter(|| Sm4Cipher::new(black_box(&key)))
    });
}

fn sm4_single_block_encrypt(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let block = [0x55u8; 16];

    c.bench_function("SM4 单块加密", |b| {
        b.iter(|| cipher.encrypt_block(black_box(&block)))
    });
}

fn sm4_single_block_decrypt(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let block = [0x55u8; 16];

    c.bench_function("SM4 单块解密", |b| {
        b.iter(|| cipher.decrypt_block(black_box(&block)))
    });
}

fn sm4_cbc_encrypt(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let iv = [0x00u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let plaintext = vec![0x55u8; 256]; // 16 个块

    c.bench_function("SM4 CBC 加密（256字节）", |b| {
        b.iter(|| cipher.encrypt_cbc(black_box(&iv), black_box(&plaintext)))
    });
}

fn sm4_cbc_decrypt(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let iv = [0x00u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let plaintext = vec![0x55u8; 256];
    let ciphertext = cipher.encrypt_cbc(&iv, &plaintext);

    c.bench_function("SM4 CBC 解密（256字节）", |b| {
        b.iter(|| cipher.decrypt_cbc(black_box(&iv), black_box(&ciphertext)))
    });
}

fn sm4_batch_encrypt(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let blocks: Vec<[u8; 16]> = (0..100).map(|_| [0x55u8; 16]).collect();

    c.bench_function("SM4 批量加密（100块）", |b| {
        b.iter(|| {
            blocks.iter()
                .map(|block| cipher.encrypt_block(black_box(block)))
                .collect::<Vec<_>>()
        })
    });
}

// ============================================================================
// 吞吐量基准测试
// ============================================================================

fn sm3_throughput(c: &mut Criterion) {
    let mut group = c.benchmark_group("SM3 吞吐量");

    for size in [64, 256, 1024, 4096].iter() {
        let data = vec![0u8; *size];
        group.throughput(criterion::Throughput::Bytes(*size as u64));
        group.bench_with_input(BenchmarkId::from_parameter(size), size, |b, _| {
            b.iter(|| Sm3Hash::hash(black_box(&data)))
        });
    }

    group.finish();
}

fn sm4_throughput(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let mut group = c.benchmark_group("SM4 吞吐量");

    for size in [16, 64, 256, 1024].iter() {
        let plaintext = vec![0u8; *size];
        group.throughput(criterion::Throughput::Bytes(*size as u64));
        group.bench_with_input(BenchmarkId::from_parameter(size), size, |b, _| {
            b.iter(|| {
                let iv = [0u8; 16];
                cipher.encrypt_cbc(black_box(&iv), black_box(&plaintext))
            })
        });
    }

    group.finish();
}

// ============================================================================
// 对比基准测试（不同实现方式）
// ============================================================================

fn sm4_implementation_comparison(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let block = [0x55u8; 16];

    let mut group = c.benchmark_group("SM4 实现对比");

    // 查表 S-box 版本
    group.bench_function("查表 S-box", |b| {
        let cipher = Sm4Cipher::new(&key);
        b.iter(|| cipher.encrypt_block(black_box(&block)))
    });

    group.finish();
}

// SM4 AES-NI 对比基准已移除（2026-06-29）：原 sbox_aesni.rs 是不可编译的死代码，
// 对应 feature sm4-aesni 已删除。后续优化路线见 docs/research/sm_perf_comparison.md。

// ============================================================================
// SM4-GCM CTR 吞吐量基准（CTR 并行化优化验证）
// ============================================================================

/// GCM CTR 路径吞吐量：直接调用 encrypt_ctr，隔离 AVX2 8 块批量优化效果。
///
/// AVX2+table-sbox 启用时，≥128 字节数据自动走 encrypt_8blocks_avx2 并行路径。
fn sm4_gcm_ctr_throughput(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let iv = [0u8; 16];
    let mut group = c.benchmark_group("SM4-GCM CTR 吞吐量");

    for size in [128, 512, 1024, 4096].iter() {
        let plaintext = vec![0u8; *size];
        group.throughput(criterion::Throughput::Bytes(*size as u64));
        group.bench_with_input(BenchmarkId::from_parameter(size), size, |b, _| {
            b.iter(|| cipher.encrypt_ctr(black_box(&iv), black_box(&plaintext)))
        });
    }

    group.finish();
}

/// 完整 GCM 加密吞吐量（含 nonce 生成 + GHASH + tag），反映端到端性能。
fn sm4_gcm_encrypt_throughput(c: &mut Criterion) {
    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let aad = b"associated_data";
    let mut group = c.benchmark_group("SM4-GCM 端到端加密吞吐量");

    for size in [128, 512, 1024, 4096].iter() {
        let plaintext = vec![0u8; *size];
        group.throughput(criterion::Throughput::Bytes(*size as u64));
        group.bench_with_input(BenchmarkId::from_parameter(size), size, |b, _| {
            b.iter(|| cipher.encrypt_with_random_nonce(black_box(&plaintext), black_box(aad)))
        });
    }

    group.finish();
}

criterion_group!(
    sm3_benches,
    sm3_single_hash,
    sm3_stream_hash,
    sm3_batch_hash,
    sm3_large_hash
);

criterion_group!(
    sm4_benches,
    sm4_key_expansion,
    sm4_single_block_encrypt,
    sm4_single_block_decrypt,
    sm4_cbc_encrypt,
    sm4_cbc_decrypt,
    sm4_batch_encrypt
);

criterion_group!(
    throughput_benches,
    sm3_throughput,
    sm4_throughput
);

criterion_group!(
    sm4_comparison_benches,
    sm4_implementation_comparison
);

criterion_group!(
    gcm_benches,
    sm4_gcm_ctr_throughput,
    sm4_gcm_encrypt_throughput
);

criterion_main!(
    sm3_benches,
    sm4_benches,
    throughput_benches,
    sm4_comparison_benches,
    gcm_benches
);