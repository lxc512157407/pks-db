//! safegcd 模逆集成测试。
//!
//! 测试策略（铁律 17）：
//! - 正常路径：单位元 / 生成元 / 阶参数
//! - 错误路径：零输入 / 偶数模数
//! - KAT 交叉验证：1024 个确定性伪随机点，safegcd 结果 vs Fermat a^(p-2) 结果

use pks_db::crypto::big_int::U256;
use pks_db::crypto::safegcd::safegcd_modinv;

/// SM2 素数 p（奇素数，GB/T 32918.5-2017）
/// p = FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFF
fn sm2_p() -> U256 {
    U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    )
}

/// SM2 阶 n（奇素数）
fn sm2_n() -> U256 {
    U256::new(
        0x53BBF40939D54123,
        0x7203DF6B21C6052B,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    )
}

/// splitmix64 确定性伪随机生成器（无外部依赖，CI 可复现）
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E3779B97F4A7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

/// 从 splitmix64 流构造 [1, p) 范围内的 U256
fn random_u256_below(state: &mut u64) -> U256 {
    U256::new(
        splitmix64(state) | 1, // 保证非零（最低位置 1）
        splitmix64(state),
        splitmix64(state),
        splitmix64(state) & 0x7FFFFFFFFFFFFFFF, // 保证 < p 的高位
    )
}

/// safegcd 对单位元的逆仍是单位元
#[test]
fn safegcd_inverse_of_one_is_one() {
    // Arrange
    let one = U256::ONE;
    let p = sm2_p();

    // Act
    let inv = safegcd_modinv(&one, &p).expect("1 必有逆元");

    // Assert
    assert_eq!(inv, one, "1^(-1) mod p 应为 1");
}

/// safegcd 对 SM2 生成元 G_x 求逆，结果非零
#[test]
fn safegcd_inverse_of_generator_is_nonzero() {
    // Arrange — SM2 基点 G 的 x 坐标
    let g_x = U256::new(
        0x71574C2A478F9737,
        0x759BD49B1B756A45,
        0x40D096E88AA0F0BB,
        0x32C4AE2C1F198119,
    );
    let p = sm2_p();

    // Act
    let inv = safegcd_modinv(&g_x, &p).expect("G_x 与 p 互素时应有逆元");

    // Assert — 逆元非零，且 (G_x * inv) mod p == 1
    assert!(!inv.is_zero(), "G_x 的逆不应为零");
    let product = g_x.mul_mod(&inv, &p);
    assert_eq!(product, U256::ONE, "G_x * inv mod p 应为 1");
}

/// safegcd 对零输入返回 None
#[test]
fn safegcd_inverse_of_zero_is_none() {
    let zero = U256::ZERO;
    let p = sm2_p();
    assert!(safegcd_modinv(&zero, &p).is_none(), "0 不应有逆元");
}

/// safegcd 对偶数模数返回 None
#[test]
fn safegcd_rejects_even_modulus() {
    let a = U256::new(3, 0, 0, 0);
    let even_p = U256::new(0xFFFFFFFFFFFFFFFE, 0, 0, 0);
    assert!(
        safegcd_modinv(&a, &even_p).is_none(),
        "偶数模数应返回 None"
    );
}

/// safegcd 对 SM2 阶 n 的求逆（验证阶参数路径）
#[test]
fn safegcd_works_with_sm2_order() {
    // Arrange
    let a = U256::new(0x123456789ABCDEF0, 0xFEDCBA9876543210, 0, 0);
    let n = sm2_n();

    // Act
    let inv = safegcd_modinv(&a, &n).expect("a 与 n 互素时应有逆元");

    // Assert
    assert!(!inv.is_zero(), "逆元不应为零");
    let product = a.mul_mod(&inv, &n);
    assert_eq!(product, U256::ONE, "a * inv mod n 应为 1");
}

/// 1024 点 KAT 交叉验证：safegcd vs Fermat a^(p-2)，两者必须逐位一致。
///
/// 这是 safegcd 正确性的核心验证——两个独立算法路径产生相同结果。
/// 使用确定性 splitmix64 PRNG，CI 可精确复现。
#[test]
fn safegcd_matches_fermat_on_1024_random_points() {
    let p = sm2_p();
    let mut state: u64 = 0xDEADBEEFCAFEBABE; // 固定种子

    for i in 0..1024u32 {
        let a = random_u256_below(&mut state);

        // safegcd 路径
        let inv_sg = safegcd_modinv(&a, &p).unwrap_or_else(|| {
            panic!("迭代 {i}: safegcd 对非零 a 返回 None（a 与奇素数 p 必然互素）")
        });

        // Fermat 路径（a^(p-2) mod p）
        let inv_fermat = a.inv_mod(&p);

        // 两条独立算法路径必须产生相同结果
        assert_eq!(
            inv_sg, inv_fermat,
            "迭代 {i}: safegcd 与 Fermat 结果不一致"
        );

        // 乘法逆元定义验证：a * inv ≡ 1 (mod p)
        let product = a.mul_mod(&inv_sg, &p);
        assert_eq!(
            product, U256::ONE,
            "迭代 {i}: a * safegcd_inv mod p != 1"
        );
    }
}
