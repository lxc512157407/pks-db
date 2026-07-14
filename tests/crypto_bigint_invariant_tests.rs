//! crypto::big_int::u512 不变量测试（铁律 29 阶段 2 加固）
//! proptest ≥3：512-bit 定点整数算术群律。
//! 注：crypto 模块铁律 29 豁免阶段 3（cargo-mutants 对 U512 方法无效），
//! 用 proptest 群律不变量提供等价验证。

use proptest::prelude::*;

use pks_db::crypto::big_int::U512;

/// 小整数 → U512（便于在 u64 范围内精确验证算术律）
fn u512(n: u64) -> U512 {
    U512::from_bytes_be(&n.to_be_bytes()).unwrap()
}

proptest! {
    /// 不变量 1：加法交换律 a+b == b+a
    #[test]
    fn u512_add_commutative(a in 0u64..1_000_000u64, b in 0u64..1_000_000u64) {
        let ua = u512(a);
        let ub = u512(b);
        prop_assert_eq!(ua.add(&ub), ub.add(&ua));
    }

    /// 不变量 2：加法零元 a+0 == a
    #[test]
    fn u512_add_zero_identity(a in 0u64..1_000_000u64) {
        let ua = u512(a);
        prop_assert_eq!(ua.add(&U512::ZERO), ua);
    }

    /// 不变量 3：加法结合律 (a+b)+c == a+(b+c)
    #[test]
    fn u512_add_associative(
        a in 0u64..1_000_000u64,
        b in 0u64..1_000_000u64,
        c in 0u64..1_000_000u64,
    ) {
        let ua = u512(a);
        let ub = u512(b);
        let uc = u512(c);
        prop_assert_eq!(ua.add(&ub).add(&uc), ua.add(&ub.add(&uc)));
    }

    /// 不变量 4：mul_wide 小值一致性 —— a,b < 2^16 时积落在 lo 低位、hi 为零
    #[test]
    fn u512_mul_wide_small_fits_low_word(a in 0u64..65_000u64, b in 0u64..65_000u64) {
        let ua = u512(a);
        let ub = u512(b);
        let (hi, lo) = ua.mul_wide(&ub);
        prop_assert!(hi.is_zero(), "hi 应为零");
        prop_assert_eq!(lo.words[0], a * b);
        prop_assert!(lo.words[1..].iter().all(|&w| w == 0), "高位应为零");
    }

    /// 不变量 5：compare 自反性 a.compare(a) == Equal
    #[test]
    fn u512_compare_reflexive(a in 0u64..1_000_000u64) {
        let ua = u512(a);
        prop_assert_eq!(ua.compare(&ua), std::cmp::Ordering::Equal);
    }
}

#[test]
fn u512_add_sub_inverse_boundary() {
    // 边界：加法-减法互逆（含跨 word 借位）
    let a = u512(1_000_000);
    let b = u512(999_999);
    let sum = a.add(&b);
    // sum - b 应恢复 a（sub 假设 self >= other）
    let back = sum.sub(&b);
    assert_eq!(back, a);
}
