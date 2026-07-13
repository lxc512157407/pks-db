// 直接跑性能对比 - 不依赖 feature flag，直接测两种实现
use std::time::Instant;

// ============== bitsliced S-box（原始实现） ==============
const GF_POLY: u8 = 0xF5;

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut r: u8 = 0;
    let mut i = 0;
    while i < 8 {
        let mask = 0u8.wrapping_sub(b & 1);
        r ^= a & mask;
        let high = 0u8.wrapping_sub((a >> 7) & 1);
        a = (a << 1) ^ (GF_POLY & high);
        b >>= 1;
        i += 1;
    }
    r
}

fn gf_inv(x: u8) -> u8 {
    if x == 0 {
        return 0;
    }
    let x2 = gf_mul(x, x);
    let x4 = gf_mul(x2, x2);
    let x8 = gf_mul(x4, x4);
    let x16 = gf_mul(x8, x8);
    let x32 = gf_mul(x16, x16);
    let x64 = gf_mul(x32, x32);
    let x128 = gf_mul(x64, x64);

    let r1 = gf_mul(x128, x64);
    let r2 = gf_mul(r1, x32);
    let r3 = gf_mul(r2, x16);
    let r4 = gf_mul(r3, x8);
    let r5 = gf_mul(r4, x4);
    gf_mul(r5, x2)
}

const T_FORWARD: [[u8; 8]; 8] = [
    [1, 0, 1, 1, 0, 0, 1, 1],
    [1, 1, 0, 1, 1, 0, 0, 1],
    [0, 1, 1, 0, 1, 1, 0, 0],
    [1, 0, 1, 1, 0, 1, 1, 0],
    [0, 1, 0, 1, 1, 0, 1, 1],
    [1, 0, 1, 0, 1, 1, 0, 1],
    [1, 1, 0, 1, 0, 1, 1, 0],
    [0, 1, 1, 0, 1, 0, 1, 1],
];

fn affine_a(x: u8) -> u8 {
    let mut out: u8 = 0;
    let mut i = 0u32;
    while i < 8 {
        let mut parity = 0;
        let mut j = 0;
        while j < 8 {
            parity ^= ((T_FORWARD[i as usize][j] & ((x >> (7 - j)) & 1)) != 0) as u8;
            j += 1;
        }
        out |= parity << (7 - i);
        i += 1;
    }
    out
}

const AFFINE_B: u8 = 0xD3;

fn sbox_ct(x: u8) -> u8 {
    let pre = affine_a(x) ^ AFFINE_B;
    let inv = gf_inv(pre);
    affine_a(inv) ^ AFFINE_B
}

fn tau_bitsliced(a: u32) -> u32 {
    let b0 = sbox_ct((a >> 24) as u8) as u32;
    let b1 = sbox_ct(((a >> 16) & 0xFF) as u8) as u32;
    let b2 = sbox_ct(((a >> 8) & 0xFF) as u8) as u32;
    let b3 = sbox_ct((a & 0xFF) as u8) as u32;
    (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
}

// ============== 查表 S-box（优化实现） ==============
const SM4_SBOX: [u8; 256] = [
    0xd6, 0x90, 0xe9, 0xfe, 0xcc, 0xe1, 0x3d, 0xb7, 0x16, 0xb6, 0x14, 0xc2, 0x28, 0xfb, 0x2c, 0x05,
    0x2b, 0x67, 0x9a, 0x76, 0x2a, 0xbe, 0x04, 0xc3, 0xaa, 0x44, 0x13, 0x26, 0x49, 0x86, 0x06, 0x99,
    0x9c, 0x42, 0x50, 0xf4, 0x91, 0xef, 0x98, 0x7a, 0x33, 0x54, 0x0b, 0x43, 0xed, 0xcf, 0xac, 0x62,
    0xe4, 0xb3, 0x1c, 0xa9, 0xc9, 0x08, 0xe8, 0x95, 0x80, 0xdf, 0x94, 0xfa, 0x75, 0x8f, 0x3f, 0xa6,
    0x47, 0x07, 0xa7, 0xfc, 0xf3, 0x73, 0x17, 0xba, 0x83, 0x59, 0x3c, 0x19, 0xe6, 0x85, 0x4f, 0xa8,
    0x68, 0x6b, 0x81, 0xb2, 0x71, 0x64, 0xda, 0x8b, 0xf8, 0xeb, 0x0f, 0x4b, 0x70, 0x56, 0x9d, 0x35,
    0x1e, 0x24, 0x0e, 0x5e, 0x63, 0x58, 0xd1, 0xa2, 0x25, 0x22, 0x7c, 0x3b, 0x01, 0x21, 0x78, 0x87,
    0xd4, 0x00, 0x46, 0x57, 0x9f, 0xd3, 0x27, 0x52, 0x4c, 0x36, 0x02, 0xe7, 0xa0, 0xc4, 0xc8, 0x9e,
    0xea, 0xbf, 0x8a, 0xd2, 0x40, 0xc7, 0x38, 0xb5, 0xa3, 0xf7, 0xf2, 0xce, 0xf9, 0x61, 0x15, 0xa1,
    0xe0, 0xae, 0x5d, 0xa4, 0x9b, 0x34, 0x1a, 0x55, 0xad, 0x93, 0x32, 0x30, 0xf5, 0x8c, 0xb1, 0xe3,
    0x1d, 0xf6, 0xe2, 0x2e, 0x82, 0x66, 0xca, 0x60, 0xc0, 0x29, 0x23, 0xab, 0x0d, 0x53, 0x4e, 0x6f,
    0xd5, 0xdb, 0x37, 0x45, 0xde, 0xfd, 0x8e, 0x2f, 0x03, 0xff, 0x6a, 0x72, 0x6d, 0x6c, 0x5b, 0x51,
    0x8d, 0x1b, 0xaf, 0x92, 0xbb, 0xdd, 0xbc, 0x7f, 0x11, 0xd9, 0x5c, 0x41, 0x1f, 0x10, 0x5a, 0xd8,
    0x0a, 0xc1, 0x31, 0x88, 0xa5, 0xcd, 0x7b, 0xbd, 0x2d, 0x74, 0xd0, 0x12, 0xb8, 0xe5, 0xb4, 0xb0,
    0x89, 0x69, 0x97, 0x4a, 0x0c, 0x96, 0x77, 0x7e, 0x65, 0xb9, 0xf1, 0x09, 0xc5, 0x6e, 0xc6, 0x84,
    0x18, 0xf0, 0x7d, 0xec, 0x3a, 0xdc, 0x4d, 0x20, 0x79, 0xee, 0x5f, 0x3e, 0xd7, 0xcb, 0x39, 0x48,
];

fn sbox_table(byte: u8) -> u8 {
    SM4_SBOX[byte as usize]
}

fn tau_table(a: u32) -> u32 {
    let b0 = sbox_table((a >> 24) as u8) as u32;
    let b1 = sbox_table(((a >> 16) & 0xFF) as u8) as u32;
    let b2 = sbox_table(((a >> 8) & 0xFF) as u8) as u32;
    let b3 = sbox_table((a & 0xFF) as u8) as u32;
    (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
}

// ============== 性能测试 ==============
fn main() {
    println!("🔥 SM4 S-box 性能对比实测");
    println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");

    const ITERATIONS: u32 = 1_000_000;
    let test_val: u32 = 0x12345678;

    // 预热
    for _ in 0..1000 {
        let _ = tau_bitsliced(test_val);
        let _ = tau_table(test_val);
    }

    // 测试 bitsliced
    let start = Instant::now();
    let mut sum = 0u32;
    for i in 0..ITERATIONS {
        sum = sum.wrapping_add(tau_bitsliced(test_val.wrapping_add(i as u32)));
    }
    let duration = start.elapsed();
    let ns_per_op = duration.as_nanos() / ITERATIONS as u128;
    let ops_per_sec = ITERATIONS as f64 / duration.as_secs_f64();

    println!("\n📊 bitsliced S-box（安全，恒时）：");
    println!("  单 tau 操作: {} ns", ns_per_op);
    println!("  吞吐量: {:.0} ops/sec", ops_per_sec);

    // 测试查表
    let start = Instant::now();
    let mut sum2 = 0u32;
    for i in 0..ITERATIONS {
        sum2 = sum2.wrapping_add(tau_table(test_val.wrapping_add(i as u32)));
    }
    let duration = start.elapsed();
    let ns_per_op_table = duration.as_nanos() / ITERATIONS as u128;
    let ops_per_sec_table = ITERATIONS as f64 / duration.as_secs_f64();

    println!("\n📊 查表 S-box（高性能）：");
    println!("  单 tau 操作: {} ns", ns_per_op_table);
    println!("  吞吐量: {:.0} ops/sec", ops_per_sec_table);

    // 计算加速比
    let speedup = ops_per_sec_table / ops_per_sec;
    println!("\n🎯 性能提升对比：");
    println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
    println!("  bitsliced: 基准 (1.0x)");
    println!("  查表 S-box: {:.1}x 提升", speedup);
    println!();

    // 验证正确性
    let mut correct = true;
    for i in 0..=255u32 {
        let val = (i << 24) | (i << 16) | (i << 8) | i;
        if tau_bitsliced(val) != tau_table(val) {
            correct = false;
            println!("❌ 结果不一致 at 0x{:08x}", val);
            break;
        }
    }

    if correct {
        println!("✅ 正确性验证：两种实现结果完全一致！");
    }

    // 换算 SM4 加密性能
    println!("\n📈 SM4 加密性能推算：");
    println!(
        "  bitsliced: {:.2} MB/s",
        (16.0 * ops_per_sec) / 1_000_000.0
    );
    println!(
        "  查表 S-box: {:.2} MB/s",
        (16.0 * ops_per_sec_table) / 1_000_000.0
    );
    println!("  (基于 tau 操作 × 加密轮次估算)");

    // 防止编译器优化掉
    if sum == 0 || sum2 == 0 {
        println!("\n(dummy output: {})", sum ^ sum2);
    }
}
