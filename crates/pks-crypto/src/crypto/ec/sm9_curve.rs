//! SM9 曲线（自 ec.rs 1:1 下沉）：Sm9Curve + G1 曲线判定。

//! 椭圆曲线基础运算 — SM2/SM9 共用
//!
//! SM2 曲线：y² = x³ + ax + b (mod p)
//! SM9 曲线：y² = x³ + b (mod p)
//!
//! 实现成熟度: [Full]

use std::sync::LazyLock;

use super::super::big_int::U256;
use super::super::ec_helpers::hex_to_bytes;
use super::super::field::Fp;
use super::point::EcPoint;

/// 验证 G1 点是否在 SM9 曲线上（y² = x³ + b，a=0）
///
/// 🟠-4 修复（09-crypto 审计）：SM9 协议中 R（封装）、sig.s（签名）、
/// c0/c_j（CP-ABE 密文）均来自外部/攻击者，配对前必须验证 on-curve。
/// SM9 G1 曲线方程为 y² = x³ + b（a=0），比 SM2 少一项 ax。
pub fn is_on_curve_sm9_g1(p: &EcPoint, curve: &Sm9Curve) -> bool {
    if p.is_infinity() {
        return true;
    }
    let lhs = p.y.sqr();
    let rhs = p.x.sqr().mul(&p.x).add(&Fp::new(curve.b, p.x.p));
    lhs == rhs
}

/// SM9 曲线参数（GM/T 0044-2025）
///
/// 🟠-1 修复（批次 04 crypto 审计）：加 `Clone, Copy` + `LazyLock` 缓存，
/// 对齐 `Sm2Curve` 的 R1 优化模式。原实现每次 `params()` 重解析 5 个 hex 字符串
/// （含 `hex_to_bytes` 的 `Vec` 分配 + `atoi` + `U256::from_bytes_be`），而 SM9
/// 配对运算（sign/wrap/pairing/key/cp_abe 共 18 处调用点）每次都重新构造。
/// 派生 Copy 因为内部仅含 U256（4×u64 数组，32 字节），复制开销远低于重解析。
#[derive(Debug, Clone, Copy)]
pub struct Sm9Curve {
    pub p: U256,
    pub b: U256,
    pub n: U256,
    pub gx: U256,
    pub gy: U256,
}

impl Sm9Curve {
    /// 返回 SM9 曲线参数（🟠-1：LazyLock 全局缓存，仅首次调用解析 hex）。
    ///
    /// 18 个调用方（sign/wrap/pairing/key/cp_abe）均经此入口。
    /// 优化前每次重解析 5 个 hex 字符串（含 atoi + Vec 分配），
    /// 批量配对场景下累积开销可达毫秒级。
    ///
    /// # Panics
    ///
    /// 仅当编译期硬编码的标准曲线参数 hex 非法（长度 > 32 字节）时 panic——
    /// GM/T 0044 标准参数恒合法，此分支不可达（不变量恒真，expect 带诊断消息保留）。
    #[allow(clippy::expect_used)] // 标准曲线常量 hex 恒合法，不可达分支
    pub fn params() -> Self {
        static SM9_CURVE: LazyLock<Sm9Curve> = LazyLock::new(|| Sm9Curve {
            p: U256::from_bytes_be(&hex_to_bytes(
                "B640000002A3A6F1D603AB4FF58EC74521F2934B1A7AEEDBE56F9B27E351457D",
            ))
            .expect("SM9 p 参数无效"),
            b: U256::from_bytes_be(&hex_to_bytes("00000005")).expect("SM9 b 参数无效"),
            n: U256::from_bytes_be(&hex_to_bytes(
                "B640000002A3A6F1D603AB4FF58EC74449F2934B18EA8BEEE56EE19CD69ECF25",
            ))
            .expect("SM9 n 参数无效"),
            gx: U256::from_bytes_be(&hex_to_bytes(
                "93DE051D62BF718FF5ED0704487D01D6E1E4086909DC3280E8C4E4817C66DDDD",
            ))
            .expect("SM9 gx 参数无效"),
            gy: U256::from_bytes_be(&hex_to_bytes(
                "21FE8DDA4F21E607631065125C395BBC1C1C00CBFA6024350C464CD70A3EA616",
            ))
            .expect("SM9 gy 参数无效"),
        });
        *SM9_CURVE
    }
}
