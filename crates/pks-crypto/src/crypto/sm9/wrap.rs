//! SM9 密钥封装与解封
//!
//! 基于 GM/T 0044-2025 国家标准。
//! 使用 R-ate 配对实现基于标识的密钥封装/解封。
//!
//! 实现成熟度: [Full]（算法已实现并带 `sm9_pairing_available` 守卫，G2 运算已修复，配对正常路径已验证）
//!
//! 修复历史：GM/T 0044.5-2016 标准参数对齐后，G2 on-curve + 配对双线性验证通过。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::super::big_int::U256;
use super::super::constant_time::crypto_retry_backoff;
use super::super::ec::{EcPoint, Sm9Curve};
use super::super::field::montgomery::Fp12Mont;
use super::super::field::{Fp, Fp2, Fp6, Fp12};
use super::super::rng;
use super::g2::EcPoint2;
use super::key::{fp12_extend_bytes, kdf};
use super::pairing::{
    cached_miller_lines, pairing_with_precomputed_g2, scalar_mul_p1_secret_window,
};
use crate::error::{PksError, PksResult};
use std::sync::{Arc, Mutex, OnceLock};

const GT_FIXED_WINDOW_BITS: usize = 4;
const GT_FIXED_WINDOWS: usize = 256 / GT_FIXED_WINDOW_BITS;
const GT_FIXED_TABLE_SIZE: usize = 1 << GT_FIXED_WINDOW_BITS;
const GT_FIXED_POW_CACHE_CAP: usize = 4;
type GtFixedPowCacheKey = [u64; 48];
type GtFixedPowCacheStore = OnceLock<Mutex<Vec<(GtFixedPowCacheKey, Arc<GtFixedPowTable>)>>>;

struct GtFixedPowTable {
    windows: Vec<[Fp12Mont; GT_FIXED_TABLE_SIZE]>,
}

static GT_FIXED_POW_CACHE: GtFixedPowCacheStore = OnceLock::new();

/// SM9 密钥封装（加密）
///
/// 步骤：
/// 1. 计算 g = e(P1, Ppub)
/// 2. 生成随机 r，R = [r]·P1
/// 3. w = g^r
/// 4. K = KDF(w || ID, klen)
/// 5. 输出 (K, R 的编码)
pub fn sm9_wrap(
    master_public: &EcPoint2,
    id: &[u8],
    key_length: usize,
) -> PksResult<(Vec<u8>, Vec<u8>)> {
    if !super::pairing::sm9_pairing_available() {
        return Err(PksError::InvalidOperation(
            pks_common::i18n::msg("SM9 key encapsulation requires standard G1×G2 non-degenerate pairing; G2/Fp2 point model not implemented in this build", &[]),
        ));
    }
    let curve = Sm9Curve::params();

    // 1. g = e(P1, Ppub) — H49 修复：使用 G2 版本配对。
    // Phase 3E：该值只依赖公开主公钥，确定且无随机数，走进程级小缓存。
    let g_gt = super::key::compute_g_precomp(&curve, master_public);
    sm9_wrap_with_g(&g_gt, id, key_length, &curve)
}

pub(crate) fn sm9_wrap_with_g_precomp(
    g_precomp: &Fp12,
    id: &[u8],
    key_length: usize,
) -> PksResult<(Vec<u8>, Vec<u8>)> {
    if !super::pairing::sm9_pairing_available() {
        return Err(PksError::InvalidOperation(
            pks_common::i18n::msg("SM9 key encapsulation requires standard G1×G2 non-degenerate pairing; G2/Fp2 point model not implemented in this build", &[]),
        ));
    }
    let curve = Sm9Curve::params();
    sm9_wrap_with_g(g_precomp, id, key_length, &curve)
}

/// KDF 输入构造的中间值复用。
///
/// 这里不缓存 KDF 结果（K 必须随随机 r 新鲜），只把 `fp12_to_bytes(w) || ID`
/// 从“两次 Vec 分配 + concat”改为“一次预留 + 追加”。这是小优化，但 wrap/unwrap
/// 都会走，且不改变任何密码学语义。
fn kdf_from_gt_and_id(w: &Fp12, id: &[u8], key_length: usize) -> PksResult<Vec<u8>> {
    let mut kdf_input = Vec::with_capacity(384 + id.len());
    fp12_extend_bytes(w, &mut kdf_input);
    kdf_input.extend_from_slice(id);
    kdf(&kdf_input, key_length)
}

fn fp12_to_mont(f: &Fp12) -> Fp12Mont {
    let p = f.a.a.a.p;
    Fp12Mont::new(
        (
            (f.a.a.a.v, f.a.a.b.v),
            (f.a.b.a.v, f.a.b.b.v),
            (f.a.c.a.v, f.a.c.b.v),
        ),
        (
            (f.b.a.a.v, f.b.a.b.v),
            (f.b.b.a.v, f.b.b.b.v),
            (f.b.c.a.v, f.b.c.b.v),
        ),
        p,
    )
}

fn fp12_from_mont(f: &Fp12Mont) -> Fp12 {
    let (a, b) = f.to_u256_pair();
    let p = f.p();
    Fp12 {
        a: Fp6 {
            a: Fp2::new(Fp::new(a.0.0, p), Fp::new(a.0.1, p)),
            b: Fp2::new(Fp::new(a.1.0, p), Fp::new(a.1.1, p)),
            c: Fp2::new(Fp::new(a.2.0, p), Fp::new(a.2.1, p)),
        },
        b: Fp6 {
            a: Fp2::new(Fp::new(b.0.0, p), Fp::new(b.0.1, p)),
            b: Fp2::new(Fp::new(b.1.0, p), Fp::new(b.1.1, p)),
            c: Fp2::new(Fp::new(b.2.0, p), Fp::new(b.2.1, p)),
        },
    }
}

fn gt_fixed_pow_cache_key(g: &Fp12) -> GtFixedPowCacheKey {
    let mut key = [0u64; 48];
    let parts = [
        &g.a.a.a, &g.a.a.b, &g.a.b.a, &g.a.b.b, &g.a.c.a, &g.a.c.b, &g.b.a.a, &g.b.a.b, &g.b.b.a,
        &g.b.b.b, &g.b.c.a, &g.b.c.b,
    ];
    for (i, fp) in parts.iter().enumerate() {
        key[i * 4..i * 4 + 4].copy_from_slice(&fp.v.words);
    }
    key
}

fn gt_fixed_pow_table(g: &Fp12) -> Arc<GtFixedPowTable> {
    let key = gt_fixed_pow_cache_key(g);
    let cache = GT_FIXED_POW_CACHE.get_or_init(|| Mutex::new(Vec::new()));

    if let Ok(mut entries) = cache.lock()
        && let Some(pos) = entries
            .iter()
            .position(|(cached_key, _)| *cached_key == key)
    {
        let (_, value) = entries.remove(pos);
        entries.insert(0, (key, Arc::clone(&value)));
        return value;
    }

    let p = g.a.a.a.p;
    let mut windows = Vec::with_capacity(GT_FIXED_WINDOWS);
    let mut base = fp12_to_mont(g);

    for _ in 0..GT_FIXED_WINDOWS {
        let mut table = [Fp12Mont::one(p); GT_FIXED_TABLE_SIZE];
        for digit in 1..GT_FIXED_TABLE_SIZE {
            table[digit] = table[digit - 1].mul(&base);
        }
        windows.push(table);

        for _ in 0..GT_FIXED_WINDOW_BITS {
            base = base.sqr();
        }
    }

    let value = Arc::new(GtFixedPowTable { windows });
    if let Ok(mut entries) = cache.lock() {
        entries.insert(0, (key, Arc::clone(&value)));
        entries.truncate(GT_FIXED_POW_CACHE_CAP);
    }
    value
}

fn ct_eq_mask_usize(a: usize, b: usize) -> u64 {
    let x = (a ^ b) as u64;
    let is_nonzero = (x | x.wrapping_neg()) >> 63;
    0u64.wrapping_sub(is_nonzero ^ 1)
}

fn select_gt_window_value(
    window_table: &[Fp12Mont; GT_FIXED_TABLE_SIZE],
    digit: usize,
    p: U256,
) -> Fp12Mont {
    let mut selected = Fp12Mont::one(p);
    for (idx, candidate) in window_table.iter().enumerate() {
        let mask = ct_eq_mask_usize(idx, digit);
        selected = Fp12Mont::select(candidate, &selected, mask);
    }
    selected
}

/// 固定底 GT 幂实验路径：计算 g^r。
///
/// v3.12 进一步把窗口表从普通 `Fp12` 换成 `Fp12Mont`：预计算和运行时乘法都留在
/// Montgomery 域，只在入口/出口各转换一次。缓存的是公开/确定性底数 g 的窗口表，
/// 不缓存随机 r 或最终 g^r。r 是秘密随机数，因此选择窗口值时扫描完整 16 项，
/// 避免直接 `table[digit]`。当前仍不是完整恒时证明，只是避免最明显的秘密下标访问。
pub(crate) fn gt_fixed_pow_secret(g: &Fp12, exp: &U256) -> Fp12 {
    let table = gt_fixed_pow_table(g);
    let p = g.a.a.a.p;
    let mut result = Fp12Mont::one(p);

    for (window_idx, window_table) in table.windows.iter().enumerate() {
        let bit = window_idx * GT_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((exp.words[word_idx] >> bit_idx) & 0xF) as usize;
        // CRYPTO-006 修复：无条件选值并乘。digit=0 时 select_gt_window_value 返回 one（GT 表 table[0]=Fp12Mont::one，乘法单位），
        // mul(&one) 是 no-op，但每个窗口恒执行「选值+乘」，消除零窗口分支泄漏（原 if digit!=0 泄漏 ~25% bit 信息）。
        let selected = select_gt_window_value(window_table, digit, p);
        result = result.mul(&selected);
    }

    fp12_from_mont(&result)
}

fn sm9_wrap_with_g(
    g_gt: &Fp12,
    id: &[u8],
    key_length: usize,
    curve: &Sm9Curve,
) -> PksResult<(Vec<u8>, Vec<u8>)> {
    // H53 修复：添加最大重试次数，防止无限循环
    const MAX_RETRIES: usize = 100;
    for retry in 0..MAX_RETRIES {
        // S2.8: 重试添加指数退避，避免随机源异常时高频忙等
        crypto_retry_backoff(retry);

        let mut r_bytes = [0u8; 32];
        rng::fill_random(&mut r_bytes)?;
        let r = U256::from_bytes_be(&r_bytes)?;
        if r.is_zero() || !r.lt(&curve.n) {
            continue;
        }

        // 2. R = [r]·P1。
        // r 是秘密随机数，不能走公开 fixed-base 的 table[digit]；这里使用完整扫描选择的 P1 窗口表。
        let r_point = scalar_mul_p1_secret_window(&r, curve);

        // 3. w = g^r。g 固定、r 变化，走固定底窗口表；不缓存 r 或最终 w。
        let w = gt_fixed_pow_secret(g_gt, &r);

        // 4. K = KDF(w || ID, klen)：只复用输入 buffer 构造，不缓存随机会话密钥。
        let key = kdf_from_gt_and_id(&w, id, key_length)?;

        // 5. 封装数据 = R 的编码（65 字节）
        let encapsulation = r_point.to_uncompressed_bytes().to_vec();

        return Ok((key, encapsulation));
    }
    Err(PksError::CryptoError(
        pks_common::i18n::msg("SM9 key encapsulation random generation failed (max retries exceeded)", &[]),
    ))
}

/// SM9 密钥解封（解密）
///
/// 步骤：
/// 1. 解析 R
/// 2. w' = e(R, Ppub)  （利用双线性配对的同态性：e([r]·P1, Ppub) = e(P1, Ppub)^r = g^r = w）
/// 3. K = KDF(w' || ID, klen)
pub fn sm9_unwrap(
    master_public: &EcPoint2,
    encapsulation: &[u8],
    key_length: usize,
    user_id: &[u8],
) -> PksResult<Vec<u8>> {
    if !super::pairing::sm9_pairing_available() {
        return Err(PksError::InvalidOperation(
            pks_common::i18n::msg("SM9 key decapsulation requires standard G1×G2 non-degenerate pairing; G2/Fp2 point model not implemented in this build", &[]),
        ));
    }
    if encapsulation.len() != 65 || encapsulation[0] != 0x04 {
        return Err(PksError::CryptoError(
            pks_common::i18n::msg("SM9 wrapped data malformed: must be 65 bytes with first byte 0x04", &[]),
        ));
    }

    let curve = Sm9Curve::params();
    let r_x = U256::from_bytes_be(&encapsulation[1..33])?;
    let r_y = U256::from_bytes_be(&encapsulation[33..65])?;
    let r_point = EcPoint::new(Fp::new(r_x, curve.p), Fp::new(r_y, curve.p));

    // 🟠-4 修复（09-crypto 审计）：R 来自外部封装数据，攻击者可构造任意点。
    // 配对前必须验证 on-curve + 非无穷远点，否则攻击者操控 R 可影响派生密钥。
    // 反证：❌ pairing 内部不做点验证，对任意 G1/G2 点都执行 Miller loop。
    if r_point.is_infinity() || !crate::crypto::ec::is_on_curve_sm9_g1(&r_point, &curve) {
        return Err(PksError::CryptoError(
            pks_common::i18n::msg("SM9 decapsulation failed: R is not a valid SM9 G1 curve point (invalid-curve defense)", &[]),
        ));
    }

    // 2. w' = e(R, Ppub)（G1×G2 配对，与 wrap 中 e(P1, Ppub)^r 一致）。
    // Ppub 是固定 G2 点，复用 Miller line 表；R 每个密文不同，仍在运行时求值。
    let ppub_lines = cached_miller_lines(master_public, &curve);
    let w = pairing_with_precomputed_g2(&r_point, &ppub_lines, &curve);

    // 3. K = KDF(w || ID, klen)：只复用输入 buffer 构造，不缓存解封结果。
    kdf_from_gt_and_id(&w, user_id, key_length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::sm9::Sm9MasterKey;

    #[test]
    fn gt_fixed_pow_mont_matches_normal_pow() {
        let master = Sm9MasterKey::generate().expect("master key");
        let g = master.g_precomp;
        let exponents = [
            U256::ONE,
            U256::new(
                0x1234_5678_9ABC_DEF0,
                0x0FED_CBA9_8765_4321,
                0x55AA_55AA_55AA_55AA,
                0xAA55_AA55_AA55_AA55,
            ),
            U256::new(
                0xFFFF_FFFF_FFFF_FFFE,
                0x0123_4567_89AB_CDEF,
                0x1111_2222_3333_4444,
                0x5555_6666_7777_8888,
            ),
        ];

        for exp in exponents {
            assert_eq!(gt_fixed_pow_secret(&g, &exp), g.pow(&exp));
        }
    }
}
