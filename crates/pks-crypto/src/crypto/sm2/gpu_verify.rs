//! SM2 批量验签（rayon 多核并行 + GPU 加速）
//!
//! ## 架构
//!
//! - `should_use_gpu(n)`：GPU 可用 && n >= 阈值 → 路由到本模块做批量并行验签
//! - **GPU 加速路径**：批量标量乘 `sG` 和 `tP` 在 GPU 并行计算，点加在 CPU 完成
//! - **CPU fallback 路径**：rayon 多核并行（`cargo build --no-default-features` 时自动启用）
//! - GPU compute shader (`sm2_scalar_mul.comp`) 已修复 mod_mul 的 512-bit 约简 bug
//!
//! ## 验签方程（GB/T 32918.2）
//!
//! 对每个 i，验证 `r_i == e_i + x_i (mod n)`，
//! 其中 `(x_i, y_i) = s_i·G + t_i·P`，`e_i = SM3(ZA || M_i)`，
//! `t_i = (r_i + s_i) mod n`。
//!
//! ## 标量乘优化
//!
//! - sG：8-bit comb 固定基表（`scalar_mul_g_8bit_ct_linear`，全局预计算）
//! - tP：Jacobian 坐标标量乘（`scalar_mul_pub`，公开标量无需常量时间）
//! - **GPU 路径**：所有 sG 和 tP 批量提交到 GPU 并行完成

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::sign::Sm2Signature;
use crate::crypto::big_int::U256;
use crate::crypto::ec::{EcPoint, Sm2Curve};
use crate::crypto::sm3::Sm3Hash;

/// 判断是否应使用批量并行验签路径
///
/// 动态检测：GPU 可用 && 批量数 >= 阈值。
/// 阈值由 `GPU_SM2_VERIFY_THRESHOLD` 全局原子控制（默认 64），
/// 可通过 `set_crypto_gpu_thresholds()` 运行时调整（CAMAL/RL 驱动）。
/// 小批量走 CPU 逐条路径更快（并行调度开销 > 计算收益）。
#[inline]
pub fn should_use_gpu(n: usize) -> bool {
    use std::sync::atomic::Ordering;
    pks_gpu::gpu::thresholds::is_gpu_available()
        && n >= pks_gpu::gpu::thresholds::GPU_SM2_VERIFY_THRESHOLD.load(Ordering::Relaxed)
}

/// 批量并行验签（同公钥场景）
///
/// 当 GPU 可用且批量足够大时，将所有标量乘（sG 和 tP）批量提交到 GPU，
/// 利用数千 CUDA 核心并行计算（O(N) 标量乘 → O(1) GPU 时间）。
/// 点加在 CPU 完成（轻量操作）。
pub fn batch_verify_same_pubkey_gpu(
    public_key: &EcPoint,
    za: &[u8; 32],
    messages: &[&[u8]],
    sigs: &[Sm2Signature],
) -> Vec<bool> {
    // GPU 路径：批量计算所有标量乘（公共 API 内部自动 GPU/CPU 切换）
    if should_use_gpu(sigs.len()) {
        return batch_verify_gpu_impl(public_key, za, messages, sigs);
    }

    // CPU fallback：rayon 多核并行
    batch_verify_cpu_fallback(public_key, za, messages, sigs)
}

/// CPU fallback 实现（rayon 多核并行）
#[inline(never)]
fn batch_verify_cpu_fallback(
    public_key: &EcPoint,
    za: &[u8; 32],
    messages: &[&[u8]],
    sigs: &[Sm2Signature],
) -> Vec<bool> {
    use rayon::prelude::*;
    let curve = Sm2Curve::params();
    (0..sigs.len())
        .into_par_iter()
        .map(|i| verify_single_cpu(public_key, za, messages[i], &sigs[i], &curve))
        .collect()
}

/// 推入无效占位项（预检失败时填零，保持索引对齐）
#[inline]
fn push_invalid_slot(
    precomputed: &mut Vec<(U256, U256)>,
    s_scalars: &mut Vec<u32>,
    t_scalars: &mut Vec<u32>,
) {
    precomputed.push((U256::ZERO, U256::ZERO));
    s_scalars.extend_from_slice(&[0u32; 8]);
    t_scalars.extend_from_slice(&[0u32; 8]);
}

/// U256 -> [u32; 8]（little-endian，GPU shader 兼容格式）
fn to_arr(v: &U256) -> [u32; 8] {
    let mut a = [0u32; 8];
    let _ = v.to_u32_slice(&mut a);
    a
}

/// 从 GPU 批量结果解析第 i 个点。
/// inf 标志非零（无穷远点）或坐标解码失败时返回 None。
fn gpu_result_to_point(
    result_x: &[u32],
    result_y: &[u32],
    result_inf: &[u32],
    i: usize,
    p: U256,
) -> Option<EcPoint> {
    use crate::crypto::field::Fp;
    if result_inf[i] != 0 {
        return None;
    }
    let x = U256::from_u32_slice(&result_x[i * 8..i * 8 + 8]).ok()?;
    let y = U256::from_u32_slice(&result_y[i * 8..i * 8 + 8]).ok()?;
    Some(EcPoint::new(Fp::new(x, p), Fp::new(y, p)))
}

/// Phase 1：预计算单个签名的 (e, t) 并收集 GPU 标量。
/// 返回 None 表示该签名预检失败（调用方置 valid_mask[i]=false）。
fn precompute_single(
    sig: &Sm2Signature,
    message: &[u8],
    za: &[u8; 32],
    curve: &Sm2Curve,
) -> Option<(U256, U256, [u32; 8], [u32; 8])> {
    // 预检：r, s ∈ [1, n-1]
    if sig.r.is_zero() || sig.s.is_zero() || !sig.r.lt(&curve.n) || !sig.s.lt(&curve.n) {
        return None;
    }
    // t = (r + s) mod n，须非零（t=0 时 sG+tP=O，无法验证）
    let t = sig.r.add_mod(&sig.s, &curve.n);
    if t.is_zero() {
        return None;
    }
    // e = SM3(ZA || M)
    let mut hasher = Sm3Hash::new();
    hasher.update(za);
    hasher.update(message);
    let e = U256::from_bytes_be(&hasher.finalize()).ok()?;
    // 返回 (e, t, s_scalar, t_scalar)
    Some((e, t, to_arr(&sig.s), to_arr(&t)))
}

/// GPU 加速实现：批量计算所有 sG 和 tP
///
/// 使用公共 API `batch_sm2_scalar_mul`，内部自动处理 GPU/CPU 切换。
#[inline(never)]
fn batch_verify_gpu_impl(
    public_key: &EcPoint,
    za: &[u8; 32],
    messages: &[&[u8]],
    sigs: &[Sm2Signature],
) -> Vec<bool> {
    use crate::crypto::batch_sm2_scalar_mul;

    let n = sigs.len();
    if n == 0 {
        return vec![];
    }

    let curve = Sm2Curve::params();

    // Phase 1: 预计算所有 e_i 和 t_i，并预检 r/s ∈ [1, n-1]
    // 同时收集 s 和 t 标量用于 GPU 批处理
    let mut precomputed: Vec<(U256, U256)> = Vec::with_capacity(n);
    let mut s_scalars: Vec<u32> = Vec::with_capacity(n * 8);
    let mut t_scalars: Vec<u32> = Vec::with_capacity(n * 8);
    let mut valid_mask = vec![true; n];

    for i in 0..n {
        match precompute_single(&sigs[i], messages[i], za, &curve) {
            Some((e, t, s_arr, t_arr)) => {
                precomputed.push((e, t));
                s_scalars.extend_from_slice(&s_arr);
                t_scalars.extend_from_slice(&t_arr);
            }
            None => {
                // 预检失败：置无效并填零占位，保持索引与 GPU 批结果对齐
                valid_mask[i] = false;
                push_invalid_slot(&mut precomputed, &mut s_scalars, &mut t_scalars);
            }
        }
    }

    // 基准点 G 坐标（SM2 标准基点，little-endian u32 x 8）
    let gx_u32 = to_arr(&curve.gx);
    let gy_u32 = to_arr(&curve.gy);

    // 公钥 P 坐标（little-endian u32 x 8）
    let px_u32 = to_arr(&public_key.x.v);
    let py_u32 = to_arr(&public_key.y.v);

    // Phase 2: GPU 批量计算 sG (n 个标量乘 G)
    let sg_results = batch_sm2_scalar_mul(&s_scalars, &gx_u32, &gy_u32);

    // Phase 3: GPU 批量计算 tP (n 个标量乘 P)
    let tp_results = batch_sm2_scalar_mul(&t_scalars, &px_u32, &py_u32);

    // Phase 4: CPU 点加 + 最终验证
    let mut results = Vec::with_capacity(n);
    for i in 0..n {
        if !valid_mask[i] {
            results.push(false);
            continue;
        }

        // 解析 sG / tP 结果点（inf 非零或解码失败均判失败）
        let sg = match gpu_result_to_point(
            &sg_results.result_x,
            &sg_results.result_y,
            &sg_results.result_inf,
            i,
            curve.p,
        ) {
            Some(p) => p,
            None => {
                results.push(false);
                continue;
            }
        };
        let tp = match gpu_result_to_point(
            &tp_results.result_x,
            &tp_results.result_y,
            &tp_results.result_inf,
            i,
            curve.p,
        ) {
            Some(p) => p,
            None => {
                results.push(false);
                continue;
            }
        };

        // 点加：sG + tP
        let point = curve.add(&sg, &tp);
        if point.is_infinity() {
            results.push(false);
            continue;
        }

        // 验证 r == (e + x1) mod n
        let expected_r = precomputed[i].0.add_mod(&point.x.v, &curve.n);
        results.push(sigs[i].r.to_bytes_be() == expected_r.to_bytes_be());
    }

    results
}

/// CPU 验证单个签名（预检 → sG + tP → 点加 → SM3 → 比较）
fn verify_single_cpu(
    public_key: &EcPoint,
    za: &[u8; 32],
    message: &[u8],
    sig: &Sm2Signature,
    curve: &Sm2Curve,
) -> bool {
    // 预检：r, s ∈ [1, n-1]
    if sig.r.is_zero() || sig.s.is_zero() || !sig.r.lt(&curve.n) || !sig.s.lt(&curve.n) {
        return false;
    }

    // t = (r + s) mod n，须非零（t=0 时 sG+tP=O，无法验证）
    let t = sig.r.add_mod(&sig.s, &curve.n);
    if t.is_zero() {
        return false;
    }

    // (x1, y1) = sG + tP
    // sG: 8-bit comb 固定基表（全局预计算 G 表，最快）
    // tP: Jacobian 坐标标量乘（公开标量，无需常量时间）
    let sg = curve.scalar_mul_g_8bit_ct_linear(&sig.s);
    let tp = curve.scalar_mul_pub(&t, public_key);
    let point = curve.add(&sg, &tp);
    if point.is_infinity() {
        return false;
    }

    // e = SM3(ZA || M)
    let mut hasher = Sm3Hash::new();
    hasher.update(za);
    hasher.update(message);
    let e = match U256::from_bytes_be(&hasher.finalize()) {
        Ok(e) => e,
        Err(_) => return false,
    };

    // 验证 r == (e + x1) mod n
    let expected_r = e.add_mod(&point.x.v, &curve.n);
    sig.r.to_bytes_be() == expected_r.to_bytes_be()
}
