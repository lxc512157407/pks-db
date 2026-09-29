//! EcPoint 基础（自 ec.rs 1:1 下沉）：点结构 + 仿射加法。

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


/// 椭圆曲线点（仿射坐标）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcPoint {
    pub x: Fp,
    pub y: Fp,
    pub infinity: bool,
}

impl EcPoint {
    pub fn infinity(p: U256) -> Self {
        Self {
            x: Fp::zero(p),
            y: Fp::zero(p),
            infinity: true,
        }
    }

    pub fn new(x: Fp, y: Fp) -> Self {
        Self {
            x,
            y,
            infinity: false,
        }
    }

    pub fn is_infinity(&self) -> bool {
        self.infinity
    }

    /// 将有限仿射点按未压缩格式写入调用方缓冲区。
    ///
    /// 输出格式为 `0x04 || x || y`，总长 65 字节。显式传入缓冲区是为了避免
    /// 在 SM9 wrap/sign 热路径上反复创建临时 `Vec`。
    pub fn to_uncompressed_bytes_into(&self, out: &mut [u8; 65]) {
        out[0] = 0x04;
        out[1..33].copy_from_slice(&self.x.v.to_bytes_be());
        out[33..65].copy_from_slice(&self.y.v.to_bytes_be());
    }

    /// 返回未压缩点编码。
    pub fn to_uncompressed_bytes(&self) -> [u8; 65] {
        let mut out = [0u8; 65];
        self.to_uncompressed_bytes_into(&mut out);
        out
    }

    /// 从未压缩字节还原仿射点（`to_uncompressed_bytes` 的逆运算）。
    ///
    /// 格式：`0x04 || x(32) || y(32)` = 65 字节。`p` 是曲线素数域（SM2/SM9 不同，
    /// 由调用方传入）。点合法性（是否在曲线上）由调用方按具体曲线校验。
    pub fn from_uncompressed_bytes(bytes: &[u8], p: U256) -> crate::error::PksResult<Self> {
        use crate::error::PksError;
        if bytes.len() != 65 {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "EcPoint uncompressed encoding must be 65 bytes, got {0}",
                &[&bytes.len().to_string()],
            )));
        }
        // bytes.len() == 65 已校验；使用 get 双保险
        let first_byte = *bytes.first().ok_or_else(|| {
            PksError::ValidationError(pks_common::i18n::msg("EcPoint encoding empty", &[]))
        })?;
        if first_byte != 0x04 {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "EcPoint uncompressed encoding must start with 0x04",
                &[],
            )));
        }
        let x = U256::from_bytes_be(
            bytes.get(1..33).ok_or_else(|| {
                PksError::ValidationError(pks_common::i18n::msg(
                    "EcPoint x coordinate truncated",
                    &[],
                ))
            })?,
        )?;
        let y = U256::from_bytes_be(
            bytes.get(33..65).ok_or_else(|| {
                PksError::ValidationError(pks_common::i18n::msg(
                    "EcPoint y coordinate truncated",
                    &[],
                ))
            })?,
        )?;
        // Fp 元素要求 v < p
        if !x.lt(&p) || !y.lt(&p) {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "EcPoint coordinate out of prime-field range",
                &[],
            )));
        }
        Ok(EcPoint::new(Fp::new(x, p), Fp::new(y, p)))
    }

    /// 无分支选择：当 mask 为全 1 时返回 a，mask 为全 0 时返回 b
    #[allow(clippy::indexing_slicing)] // select 循环 w∈0..4 与 words[4] 恒等
    pub fn select(a: &EcPoint, b: &EcPoint, mask: u64) -> Self {
        let mut result = *b;
        for w in 0..4 {
            result.x.v.words[w] = (a.x.v.words[w] & mask) | (b.x.v.words[w] & !mask);
            result.y.v.words[w] = (a.y.v.words[w] & mask) | (b.y.v.words[w] & !mask);
        }
        // 无分支选择 infinity 标志
        let inf_xor = (a.infinity as u64) ^ (b.infinity as u64);
        let inf_mask = inf_xor & mask;
        result.infinity = ((b.infinity as u64) ^ inf_mask) != 0;
        result
    }
}

/// EC 点加法（仿射坐标，EC1: SM2/SM9 公共实现）
///
/// 处理无穷远点、逆元、P==Q 三种特殊情况，
/// P==Q 时调用调用方提供的 `double_fn` 执行倍点运算。
pub fn ec_add_affine(
    p1: &EcPoint,
    p2: &EcPoint,
    double_fn: impl Fn(&EcPoint) -> EcPoint,
) -> EcPoint {
    if p1.is_infinity() {
        return *p2;
    }
    if p2.is_infinity() {
        return *p1;
    }
    let p = p1.x.p;
    // L39: 移除冗余的 p1.y==zero / p2.y==zero 判定（已被 add_mod == ZERO 覆盖）
    if p1.x == p2.x && p1.y.v.add_mod(&p2.y.v, &p) == U256::ZERO {
        return EcPoint::infinity(p);
    }
    if p1.x == p2.x {
        // P == Q → 倍点
        return double_fn(p1);
    }
    // λ = (y2 - y1) / (x2 - x1)
    let dy = p2.y.sub(&p1.y);
    let dx = p2.x.sub(&p1.x);
    let lambda = dy.mul(&dx.inv());
    // x3 = λ² - x1 - x2
    let x3 = lambda.sqr().sub(&p1.x).sub(&p2.x);
    // y3 = λ(x1 - x3) - y1
    let y3 = lambda.mul(&p1.x.sub(&x3)).sub(&p1.y);
    EcPoint::new(x3, y3)
}
