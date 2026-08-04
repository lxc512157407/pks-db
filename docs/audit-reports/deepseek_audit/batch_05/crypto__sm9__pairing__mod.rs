//! SM9 R-ate 閰嶅瀹炵幇
//!
//! G1 脳 G2 鈫?GT锛圙T 鈯?Fp12*锛夊弻绾挎€ч厤瀵广€?
//! 浣跨敤鏍囧噯 R-ate Miller loop锛堝惊鐜?T=6s+2锛?6 浣嶏級+ Frobenius 鏀跺熬涓ゆ
//! + 鏈€缁堝箓鎸囨暟 SM9 鐗瑰畾鍒嗚В銆?
//!
//! 绠楁硶蹇犲疄浜?GM/T 0044.5-2016 鏍囧噯锛屽弬鑰冨疄鐜?libsmx/gm-sdk-rs銆?
//!
//! 妯″潡鎷嗗垎锛圥lan 21 Phase 1锛岄搧寰?2锛夛細
//! - `g1_scalar.rs`: G1 鏍囬噺涔樻硶銆佸浐瀹氬熀琛ㄩ璁＄畻
//! - `miller_loop.rs`: 鏍囧噯 Miller Loop銆丷-ate Miller Loop銆佺嚎鍑芥暟杈呭姪
//! - `precomputed.rs`: Miller Line 棰勮绠椼€佺紦瀛樸€佸崟閰嶅/Multi-Miller
//! - `final_exp_mont.rs`: 鏈€缁堝箓鎸囨暟锛圡ontgomery 鍩熺増鏈級
//! - `frobenius.rs`: Frobenius 鏄犲皠锛圙2 鐐圭殑 p/p虏/p鲁 鏄犲儚锛?
//! - `jacobian.rs`: G2 Jacobian 鍧愭爣杩愮畻
//! - `pairing_helpers.rs`: 绾垮嚱鏁版眰鍊艰緟鍔╋紙add_and_line/double_and_line 绛夛級

pub mod final_exp_mont;
pub mod frobenius;
pub mod g1_scalar;
pub(crate) mod jacobian;
pub(crate) mod miller_loop;
pub(crate) mod pairing_helpers;
pub(crate) mod precomputed;

use crate::crypto::ec::{EcPoint, Sm9Curve};
use crate::crypto::field::Fp12;

use super::g2::EcPoint2;

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// 鍏紑 API
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// 褰撳墠鏋勫缓鏄惁鍏峰鏍囧噯 SM9 G1脳G2 闈為€€鍖栭厤瀵硅兘鍔涖€?
pub fn sm9_pairing_available() -> bool {
    true
}

/// SM9 閰嶅 G1脳G1锛堜富瑕佺敤浜庤皟璇?鍐呴儴娴嬭瘯锛屾爣鍑?SM9 鎿嶄綔浣跨敤 G1脳G2 鐗堟湰锛夈€?
pub fn sm9_pairing_g1(p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop::miller_loop(p, q, &curve.n, curve);
    final_exp_mont::final_exponentiation_mont(&f)
}

/// SM9 R-ate 閰嶅 e(P, Q)锛欸1 脳 G2 鈫?GT
///
/// P 鈭?G1锛團p 鐐癸級锛孮 鈭?G2锛團p2 鐐癸級銆?
/// 绠楁硶锛歊-ate Miller loop锛堝惊鐜?T=6s+2锛?6 浣嶏級+ Frobenius 鏀跺熬涓ゆ + 鏈€缁堝箓鎸囨暟銆?
///
/// 鎴愭湰缁撴瀯锛團inesse, arXiv:2509.10051锛夛細Miller loop 鈮?40%锛宖inal exp 鈮?60%銆?
pub fn sm9_pairing(p: &EcPoint, q: &EcPoint2, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop::miller_loop_r_ate(q, p, curve);
    final_exp_mont::final_exponentiation_mont(&f)
}

/// Benchmark 涓撶敤锛氶獙绛剧湡瀹炵儹璺緞閰嶅锛圡ontgomery 鍏ㄩ摼璺級銆?
#[doc(hidden)]
pub fn bench_verify_pairing_mont(
    s: &EcPoint,
    q_id: &EcPoint2,
    h_p1: &EcPoint,
    ppub: &EcPoint2,
    curve: &Sm9Curve,
) -> Fp12 {
    let ppub_lines = precomputed::cached_miller_lines(ppub, curve);
    precomputed::multi_miller_pairing_with_precomputed_second(s, q_id, h_p1, &ppub_lines, curve)
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// re-export 瀛愭ā鍧楀叕鍏?API锛堜繚鎸佸閮ㄨ皟鐢ㄤ笉鍙橈級
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// 最终幂指数 Montgomery 域版本（测试可见，铁律17 方案2）
#[doc(hidden)]
pub use final_exp_mont::{final_exponentiation_from_mont, gt_pow_mont};
/// G2 Frobenius 映射（测试可见，铁律17 方案2）
#[doc(hidden)]
pub use frobenius::{g2_frobenius_p, g2_frobenius_p2_neg};
pub use g1_scalar::{ec_add, scalar_mul_ec, scalar_mul_ec_public};
/// G1 鍥哄畾鍩烘爣閲忎箻涓庣敓鎴愬厓锛堟祴璇曞彲瑙侊紝閾佸緥17 鏂规2锛?
#[doc(hidden)]
pub use g1_scalar::{g1_generator, scalar_mul_p1_public, scalar_mul_p1_secret_window};
/// G1 变基常量时间标量乘（Montgomery ladder，签名 nonce 专用，CRYPTO-002 变基路径）
pub use jacobian::scalar_mul_g1_var_ct;
pub(crate) use precomputed::{
    MillerLineTable, cached_miller_lines, multi_miller_pairing_with_precomputed_lines,
    multi_miller_pairing_with_precomputed_second, pairing_with_precomputed_g2,
};
