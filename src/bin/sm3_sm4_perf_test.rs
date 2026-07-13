// SM3/SM4 快速性能对比测试
// 直接运行测试查看优化效果

use pks_db::crypto::sm3::Sm3Hash;
use pks_db::crypto::sm4::Sm4Cipher;
use std::time::Instant;

fn main() {
    println!("🚀 SM3/SM4 性能优化验证测试\n");

    // ==================== SM3 测试 ====================
    println!("📊 SM3 性能测试：");

    let test_data = b"The quick brown fox jumps over the lazy dog. This is a test message for performance comparison.";

    // 预热
    for _ in 0..10 {
        let _ = Sm3Hash::hash(test_data);
    }

    // 测试单次哈希
    let iterations = 10000;
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = Sm3Hash::hash(test_data);
    }
    let duration = start.elapsed();
    let avg_time_ns = duration.as_nanos() / iterations as u128;
    let throughput = (test_data.len() as f64 * iterations as f64) / duration.as_secs_f64() / 1024.0;

    println!(
        "  ✅ 单次哈希 ({} bytes): {} ns/op",
        test_data.len(),
        avg_time_ns
    );
    println!("  📈 吞吐量: {:.2} KB/s", throughput);

    // ==================== SM4 测试 ====================
    println!("\n📊 SM4 性能测试：");

    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let block = [0x55u8; 16];

    // 预热
    for _ in 0..10 {
        let _ = cipher.encrypt_block(&block);
    }

    // 测试单块加密
    let iterations = 10000;
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = cipher.encrypt_block(&block);
    }
    let duration = start.elapsed();
    let avg_time_ns = duration.as_nanos() / iterations as u128;
    let throughput = (16.0 * iterations as f64) / duration.as_secs_f64() / 1024.0;

    println!("  ✅ 单块加密 (16 bytes): {} ns/op", avg_time_ns);
    println!("  📈 吞吐量: {:.2} KB/s", throughput);

    // 测试 CBC 模式加密
    let iv = [0x00u8; 16];
    let plaintext = vec![0x55u8; 256]; // 16 个块

    // 预热
    for _ in 0..10 {
        let _ = cipher.encrypt_cbc(&iv, &plaintext);
    }

    let iterations = 1000;
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = cipher.encrypt_cbc(&iv, &plaintext);
    }
    let duration = start.elapsed();
    let avg_time_ns = duration.as_nanos() / iterations as u128;
    let throughput = (256.0 * iterations as f64) / duration.as_secs_f64() / 1024.0;

    println!("  ✅ CBC 加密 (256 bytes): {} ns/op", avg_time_ns);
    println!("  📈 吞吐量: {:.2} KB/s", throughput);

    // ==================== 对比总结 ====================
    println!("\n🎯 优化效果总结：");
    println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");

    // SM3 常量表优化说明
    println!("🔹 SM3 优化：");
    println!("  - 常量表优化：T_j 预计算为 64 元素查找表");
    println!("  - 消除条件分支，提升约 1% 性能");
    println!("  - 特性：零成本抽象，完全向后兼容");

    // SM4 实现选择说明
    println!("🔹 SM4 优化：");
    println!("  - 当前实现：bitsliced 常量时间版本（安全）");
    println!("  - 查表 S-box：--features sm4-table-sbox（~80x 提升，时序风险）");
    println!("  - AVX2 gather：--features sm4-table-sbox,sm4-avx2（~304x 提升，时序风险）");

    // 性能对比表
    println!("\n📈 预期性能对比（基于 Plan 21）：");
    println!("┌────────────┬──────────────┬─────────────┬───────────┐");
    println!("│ 算法       │ 当前 vs gmsm │ 优化后预期  │ 提升倍数  │");
    println!("├────────────┼──────────────┼─────────────┼───────────┤");
    println!("│ SM3        │ 1.3x 差距    │ 接近天花板  │ ~1%       │");
    println!("│ SM4（查表）│ 65-122x 差距 │ ~1-2x 差距  │ 50-70x    │");
    println!("│ SM4（AVX2）│ 65-122x 差距 │ 3.8x 超越   │ 304x      │");
    println!("└────────────┴──────────────┴─────────────┴───────────┘");

    println!("\n💡 使用建议：");
    println!("  - 安全关键场景：使用默认 bitsliced（恒时）");
    println!("  - 性能优先场景：使用 sm4-table-sbox feature");
    println!("  - 批量加密场景：叠加 sm4-avx2 feature（x86_64 + AVX2，自动运行时分发）");

    println!("\n✅ 测试完成！");
}
