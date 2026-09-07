// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
//! G1 鏍囬噺涔樻硶涓庡浐瀹氬熀棰勮绠?
//!
//! 鍖呭惈 SM9 G1 鐢熸垚鍏冪紦瀛樸€佸浐瀹氬熀绐楀彛琛ㄩ璁＄畻銆佸叕寮€/绉樺瘑鏍囬噺涔樸€?
//! 鎷嗗垎鑷?pairing/mod.rs锛圥lan 21 Phase 1锛岄搧寰?2锛氭牳蹇冮€昏緫 鈮?00 琛岋級銆?

use std::sync::OnceLock;

use crate::crypto::big_int::U256;
use crate::crypto::ec::{EcPoint, Sm9Curve, ec_add_affine};
use crate::crypto::field::Fp;

use super::jacobian::G1Jacobian;
use super::pairing_helpers::ec_double;

static SM9_G1_GENERATOR: OnceLock<EcPoint> = OnceLock::new();

/// SM9 G1 鏍囧噯鐢熸垚鍏?P1銆?
///
/// 涓轰粈涔堢紦瀛橈細P1 鏄爣鍑嗗浐瀹氱偣锛屽緢澶氳矾寰勯兘鎵嬪啓 `EcPoint::new(Fp::new(gx), Fp::new(gy))`銆?
/// 杩欒櫧涓嶆槸澶х摱棰堬紝浣嗙粺涓€鎴愪竴涓?OnceLock helper 鍙互閬垮厤閲嶅鏋勯€犮€佸噺灏戝鍒剁矘璐撮敊璇紝
/// 涔熻璇讳唬鐮佺殑浜虹煡閬撹繖閲岀敤鐨勬槸绯荤粺鐢熸垚鍏冭€屼笉鏄笟鍔′复鏃剁偣銆?
pub fn g1_generator(curve: &Sm9Curve) -> EcPoint {
    *SM9_G1_GENERATOR
        .get_or_init(|| EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p)))
}

const G1_FIXED_WINDOW_BITS: usize = 4;
const G1_FIXED_WINDOWS: usize = 256 / G1_FIXED_WINDOW_BITS;
const G1_FIXED_TABLE_SIZE: usize = 1 << G1_FIXED_WINDOW_BITS;
static SM9_P1_FIXED_BASE_TABLE: OnceLock<Vec<[EcPoint; G1_FIXED_TABLE_SIZE]>> = OnceLock::new();

fn p1_fixed_base_table(curve: &Sm9Curve) -> &'static Vec<[EcPoint; G1_FIXED_TABLE_SIZE]> {
    SM9_P1_FIXED_BASE_TABLE.get_or_init(|| {
        let mut windows = Vec::with_capacity(G1_FIXED_WINDOWS);
        let mut base = g1_generator(curve);

        for _ in 0..G1_FIXED_WINDOWS {
            let mut table = [EcPoint::infinity(curve.p); G1_FIXED_TABLE_SIZE];
            table[1] = base;
            for digit in 2..G1_FIXED_TABLE_SIZE {
                table[digit] = ec_add(&table[digit - 1], &base, curve);
            }
            windows.push(table);

            for _ in 0..G1_FIXED_WINDOW_BITS {
                base = ec_double(&base, curve);
            }
        }

        windows
    })
}

/// 鍥哄畾鍩?P1 鐨?G1 鏍囬噺涔橈紙浠呯敤浜庡叕寮€鏍囬噺锛夈€?
///
/// 褰撳墠鐢ㄤ簬楠岀閲岀殑 `[h]P1`锛屽叾涓?`h` 鏄鍚嶄腑鍏紑鐨勬寫鎴樺€笺€備笉瑕佹妸鏈嚱鏁扮敤浜?
/// 鐢ㄦ埛绉侀挜娲剧敓閲岀殑绉樺瘑鏍囬噺 `t2`锛氱獥鍙ｈ〃鏌ヨ涓嶆槸甯搁噺鏃堕棿锛岀瀵嗘爣閲忎粛璧?
/// [`scalar_mul_ec`]銆?
#[doc(hidden)]
pub fn scalar_mul_p1_public(k: &U256, curve: &Sm9Curve) -> EcPoint {
    let table = p1_fixed_base_table(curve);
    let mut result = G1Jacobian::identity(curve.p);

    for (window_idx, window_table) in table.iter().enumerate() {
        let bit = window_idx * G1_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((k.words[word_idx] >> bit_idx) & 0xF) as usize;
        if digit != 0 {
            result = result.add_affine(&window_table[digit]);
        }
    }

    result.to_affine()
}

fn ct_eq_mask_usize(a: usize, b: usize) -> u64 {
    let x = (a ^ b) as u64;
    let is_nonzero = (x | x.wrapping_neg()) >> 63;
    0u64.wrapping_sub(is_nonzero ^ 1)
}

fn select_g1_window_point(
    window_table: &[EcPoint; G1_FIXED_TABLE_SIZE],
    digit: usize,
    p: U256,
) -> EcPoint {
    let mut selected = EcPoint::infinity(p);
    for (idx, candidate) in window_table.iter().enumerate() {
        let mask = ct_eq_mask_usize(idx, digit);
        selected = EcPoint::select(candidate, &selected, mask);
    }
    selected
}

/// 鍥哄畾鍩?P1 鐨?secret 鏍囬噺涔樺姞閫熻矾寰勩€?
///
/// 鐢ㄤ簬 wrap 閲岀殑 `[r]P1`锛歳 鏄瀵嗛殢鏈烘暟锛屼笉鑳藉儚鍏紑鏍囬噺 `[h]P1` 閭ｆ牱
/// `table[digit]` 鐩存帴绱㈠紩銆傝繖閲屽姣忎釜绐楀彛鎵弿瀹屾暣 16 椤癸紝鐢?mask-select 閫夌偣锛?
/// 閬垮厤閫氳繃琛ㄤ笅鏍囨硠闇?digit銆?
#[doc(hidden)]
pub fn scalar_mul_p1_secret_window(k: &U256, curve: &Sm9Curve) -> EcPoint {
    let table = p1_fixed_base_table(curve);
    let mut result = G1Jacobian::identity(curve.p);

    for (window_idx, window_table) in table.iter().enumerate() {
        let bit = window_idx * G1_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((k.words[word_idx] >> bit_idx) & 0xF) as usize;
        // CRYPTO-006 修复：无条件选点并累加。digit=0 时 select_g1_window_point 返回 identity（G1 表 table[0]=infinity），
        // add_affine(&identity) 是 no-op（jacobian.rs add_affine 首行 q.is_infinity 早退返回 self），每个窗口恒执行「选值+点加」，
        // 消除零窗口分支泄漏。注：add_affine 内部仍有 h/r 是否为零的细粒度分支，完整恒时需 branchless 点加（后续 crypto 硬化项）。
        let selected = select_g1_window_point(window_table, digit, curve.p);
        result = result.add_affine(&selected);
    }

    result.to_affine()
}

/// 妞渾鏇茬嚎鏍囬噺涔樻硶锛坉ouble-and-add锛?
pub fn scalar_mul_ec(k: &U256, p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    let mut result = EcPoint::infinity(curve.p);
    let mut base = *p;
    let mut exp = *k;

    while !exp.is_zero() {
        if exp.is_odd() {
            result = ec_add(&result, &base, curve);
        }
        base = ec_double(&base, curve);
        exp = exp.shr1();
    }
    result
}

/// SM9 鏍囬噺涔樻硶锛堜娇鐢ㄩ粯璁ゆ洸绾垮弬鏁帮紝渚涘閮?CPU 鍥為€€浣跨敤锛?
pub fn scalar_mul_ec_public(k: &U256, p: &EcPoint) -> EcPoint {
    scalar_mul_ec(k, p, &Sm9Curve::params())
}

/// 鐐瑰姞娉曪紙EC1: 濮旀墭缁?ec::ec_add_affine 鍏叡瀹炵幇锛?
pub fn ec_add(p1: &EcPoint, p2: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    ec_add_affine(p1, p2, |p| ec_double(p, curve))
}
