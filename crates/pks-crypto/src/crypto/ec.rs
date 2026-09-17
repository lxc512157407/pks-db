//! 椭圆曲线基础运算 — SM2/SM9 共用
//!
//! SM2 曲线：y² = x³ + ax + b (mod p)
//! SM9 曲线：y² = x³ + b (mod p)
//!
//! 实现成熟度: [Full]

use std::sync::LazyLock;

use super::big_int::U256;
use super::ec_helpers::hex_to_bytes;
use super::field::Fp;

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
            return Err(PksError::ValidationError(format!(
                "EcPoint 未压缩编码必须 65 字节，实际 {}",
                bytes.len()
            )));
        }
        // bytes.len() == 65 已校验；使用 get 双保险
        let first_byte = *bytes.first().ok_or_else(|| {
            PksError::ValidationError("EcPoint 编码为空".into())
        })?;
        if first_byte != 0x04 {
            return Err(PksError::ValidationError(
                "EcPoint 未压缩编码必须以 0x04 开头".into(),
            ));
        }
        let x = U256::from_bytes_be(
            bytes.get(1..33).ok_or_else(|| {
                PksError::ValidationError("EcPoint x 坐标截断".into())
            })?,
        )?;
        let y = U256::from_bytes_be(
            bytes.get(33..65).ok_or_else(|| {
                PksError::ValidationError("EcPoint y 坐标截断".into())
            })?,
        )?;
        // Fp 元素要求 v < p
        if !x.lt(&p) || !y.lt(&p) {
            return Err(PksError::ValidationError(
                "EcPoint 坐标超出素数域范围".into(),
            ));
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

/// SM2 曲线参数（GB/T 32918.5-2017）
///
/// R1 优化：params() 用 LazyLock 全局缓存，避免每次 SM2 操作重解析 6 个 hex 字符串。
/// 派生 Copy 因为内部仅含 U256（4×u64 数组，32 字节），复制开销远低于重解析。
#[derive(Clone, Copy)]
pub struct Sm2Curve {
    pub p: U256,
    pub a: U256,
    pub b: U256,
    pub n: U256,
    pub gx: U256,
    pub gy: U256,
}

impl Sm2Curve {
    /// 返回 SM2 曲线参数（R1：LazyLock 全局缓存，仅首次调用解析 hex）。
    ///
    /// 13 个调用方（sign/verify/encrypt/decrypt/keygen/ecdh）均经此入口，
    /// 优化前每次重解析 6 个 hex 字符串（含 atoi + Vec 分配）。
    ///
    /// # Panics
    ///
    /// 仅当编译期硬编码的标准曲线参数 hex 非法（长度 > 32 字节）时 panic——
    /// GB/T 32918 标准参数恒合法，此分支不可达（不变量恒真，expect 带诊断消息保留）。
    #[allow(clippy::expect_used)] // 标准曲线常量 hex 恒合法，不可达分支
    pub fn params() -> Self {
        static SM2_CURVE: LazyLock<Sm2Curve> = LazyLock::new(|| Sm2Curve {
            p: U256::from_bytes_be(&hex_to_bytes(
                "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFF",
            ))
            .expect("SM2 p 参数无效"),
            a: U256::from_bytes_be(&hex_to_bytes(
                "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFC",
            ))
            .expect("SM2 a 参数无效"),
            b: U256::from_bytes_be(&hex_to_bytes(
                "28E9FA9E9D9F5E344D5A9E4BCF6509A7F39789F515AB8F92DDBCBD414D940E93",
            ))
            .expect("SM2 b 参数无效"),
            n: U256::from_bytes_be(&hex_to_bytes(
                "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFF7203DF6B21C6052B53BBF40939D54123",
            ))
            .expect("SM2 n 参数无效"),
            gx: U256::from_bytes_be(&hex_to_bytes(
                "32C4AE2C1F1981195F9904466A39C9948FE30BBFF2660BE1715A4589334C74C7",
            ))
            .expect("SM2 gx 参数无效"),
            gy: U256::from_bytes_be(&hex_to_bytes(
                "BC3736A2F4F6779C59BDCEE36B692153D0A9877CC62A474002DF32E52139F0A0",
            ))
            .expect("SM2 gy 参数无效"),
        });
        *SM2_CURVE
    }

    pub fn generator(&self) -> EcPoint {
        EcPoint::new(Fp::new(self.gx, self.p), Fp::new(self.gy, self.p))
    }

    /// 点加法：P + Q（RCB 完备公式，常量时间路径）
    pub fn add(&self, p1: &EcPoint, p2: &EcPoint) -> EcPoint {
        let b_fp = Fp::new(self.b, self.p);
        let p1_proj = crate::crypto::ec_rcb::ProjectivePoint::from_affine(p1);
        let p2_proj = crate::crypto::ec_rcb::ProjectivePoint::from_affine(p2);
        p1_proj
            .add_rcb(&p2_proj, &b_fp)
            .to_affine()
            .unwrap_or_else(|| EcPoint::infinity(self.p))
    }

    /// 点倍乘：2P
    pub fn double(&self, p: &EcPoint) -> EcPoint {
        if p.is_infinity() {
            return *p;
        }
        if p.y.is_zero() {
            return EcPoint::infinity(self.p);
        }

        let a = Fp::new(self.a, self.p);
        let three = Fp::new(U256::new(3, 0, 0, 0), self.p);
        let two = Fp::new(U256::new(2, 0, 0, 0), self.p);

        // λ = (3x² + a) / (2y)
        let lambda = p.x.sqr().mul(&three).add(&a).mul(&two.mul(&p.y).inv());

        // x3 = λ² - 2x
        let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
        // y3 = λ(x - x3) - y
        let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);

        EcPoint::new(x3, y3)
    }

    /// 标量乘法 kP（仿射 double-and-add，非常量时间）。
    ///
    /// **安全警告**：当前实现使用数据依赖分支（bit=1 才点加），
    /// 点加次数编码标量的汉明重量，存在时序侧信道泄漏风险。
    /// **秘密标量（私钥 d、签名 nonce k）禁用此函数**，
    /// 须改用 `scalar_mul_ct`（Montgomery ladder，常量时间）。
    ///
    /// S14.2 备注：RCB complete formula 在复验中产生不在曲线上的点，
    /// 当前生产路径回退到已验证的仿射 double-and-add 公式。
    /// CRYPTO-004 修复：原文档虚假声称 "constant-time"，已在 2026-07-01 修正。
    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {
        crate::crypto::ec_rcb::scalar_mul_rcb(k, p, self.p, self.b)
    }

    /// 标量乘法 kG（固定基 G，公开标量专用，plan21 §6½ R3）。
    ///
    /// 用 4-bit 窗口预计算表，比仿射 `scalar_mul` 快约 4.5x。
    ///
    /// **安全警告**：非常量时间（数据依赖分支），仅用于公开标量
    /// （验签 s、密钥派生）。签名随机 k、私钥 d 等秘密标量禁用，须用 `scalar_mul`。
    pub fn scalar_mul_pub_g(&self, k: &U256) -> EcPoint {
        crate::crypto::ec_jacobian::scalar_mul_fixed_g(k)
    }

    /// 标量乘法 kG（固定基 G，**常量时间**，秘密标量专用，plan21 §6½ 算法层）。
    ///
    /// 用同一张 G 的 4-bit 预计算表，但查表走 ct_select（无分支、无 cache 泄露），
    /// 每窗口恒加（含 nibble=0 时加 identity）。
    ///
    /// **安全**：常量时间，可用于签名随机 k。相比 `scalar_mul_ct`（Montgomery ladder）
    /// 利用预计算表省一半点加，预期快 ~2x。
    pub fn scalar_mul_g_ct(&self, k: &U256) -> EcPoint {
        crate::crypto::ec_jacobian::scalar_mul_fixed_g_ct(k)
    }

    /// 固定基 G 标量乘法 kG（常量时间 8-bit comb 表，plan21 §6½ R7）。
    ///
    /// 8-bit 窗口（32 次 add，vs 4-bit 的 64 次），预期比 4-bit 快 ~1.5x。
    /// CT 查表保护秘密标量 k，适用于签名随机 k。
    pub fn scalar_mul_g_8bit_ct(&self, k: &U256) -> EcPoint {
        crate::crypto::ec_ct::scalar_mul_fixed_g_8bit_ct(k)
    }

    /// 固定基 G 标量乘法 kG（常量时间 8-bit 线性 ct_select，plan21 §6½ R7）。
    ///
    /// 实测比二分树版本快 ~17μs（无栈分配 + 少 50% XOR 操作）。
    /// 诊断对比用，正式路径待 plan 决策。
    #[allow(dead_code)]
    pub fn scalar_mul_g_8bit_ct_linear(&self, k: &U256) -> EcPoint {
        crate::crypto::ec_ct::scalar_mul_fixed_g_8bit_ct_linear(k)
    }

    /// 标量乘法 kP（非固定基，公开标量专用，plan21 Phase C）。
    ///
    /// 用 Jacobian 坐标（循环内 0 次模逆），比仿射 `scalar_mul` 快约 3.4x。
    ///
    /// **安全警告**：非常量时间（double-and-add 分支），仅用于公开标量
    /// （验签 t、公开点运算）。秘密标量禁用，须用 `scalar_mul`。
    pub fn scalar_mul_pub(&self, k: &U256, p: &EcPoint) -> EcPoint {
        crate::crypto::ec_jacobian::scalar_mul_jacobian(k, p, self.p)
    }

    /// 标量乘法 kP（常量时间 Montgomery ladder，秘密标量专用，plan21 §6½ R4）。
    ///
    /// 签名路径的 k 是秘密随机数，必须常量时间抗 SPA/timing 侧信道。
    /// 走 Jacobian+Jacobian Montgomery ladder，循环内 0 次模逆，
    /// 相比仿射 scalar_mul_rcb（256 次 inv）预期加速 ~10x。
    pub fn scalar_mul_ct(&self, k: &U256, p: &EcPoint) -> EcPoint {
        crate::crypto::ec_ct::scalar_mul_jacobian_ct(k, p, self.p)
    }

    /// 双基多标量乘 s·G + t·P（Shamir's trick，公开标量专用，plan21 验签加速）。
    ///
    /// 共享 256 次 double 循环，比分开算 `scalar_mul_pub_g(s) + scalar_mul_pub(t, P)`
    /// 再做一次点加快约 1.5x。验签核心运算 (x1,y1)=sG+tP 的最优路径。
    ///
    /// **安全警告**：非常量时间，仅用于公开标量（验签 s、t）。
    pub fn scalar_mul_shamir_pub(&self, s: &U256, t: &U256, p: &EcPoint) -> EcPoint {
        crate::crypto::ec_jacobian::scalar_mul_shamir(s, t, p)
    }

    /// 验证点是否在曲线上
    pub fn is_on_curve(&self, p: &EcPoint) -> bool {
        if p.is_infinity() {
            return true;
        }
        // y² = x³ + ax + b
        let lhs = p.y.sqr();
        let rhs =
            p.x.sqr()
                .mul(&p.x)
                .add(&Fp::new(self.a, self.p).mul(&p.x))
                .add(&Fp::new(self.b, self.p));
        lhs == rhs
    }

    /// 点取负：-P = (x, -y)
    pub fn neg(&self, p: &EcPoint) -> EcPoint {
        if p.is_infinity() {
            return *p;
        }
        EcPoint::new(p.x, p.y.neg())
    }
}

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

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 19：ec.rs 首覆盖——SM2 曲线群律与序列化。

    use super::*;

    #[test]
    fn generator_is_on_sm2_curve() {
        let c = Sm2Curve::params();
        let g = c.generator();
        assert!(!g.is_infinity());
        // y² = x³ + ax + b (mod p)
        let lhs = g.y.sqr();
        let a = Fp::new(c.a, c.p);
        let b = Fp::new(c.b, c.p);
        let rhs = g.x.sqr().mul(&g.x).add(&a.mul(&g.x)).add(&b);
        assert_eq!(lhs, rhs, "生成元满足曲线方程");
    }

    #[test]
    fn infinity_identity_law() {
        let c = Sm2Curve::params();
        let g = c.generator();
        let inf = EcPoint::infinity(c.p);
        // G + O = G
        let sum = c.add(&g, &inf);
        assert_eq!(sum.x, g.x);
        assert_eq!(sum.y, g.y);
        assert!(!sum.is_infinity());
        // O + G = G
        let sum2 = c.add(&inf, &g);
        assert_eq!(sum2.x, g.x);
        // 2O = O
        assert!(c.double(&inf).is_infinity());
        // 0·G = O
        let zero_k = U256::ZERO;
        assert!(c.scalar_mul_g_ct(&zero_k).is_infinity(), "0·G = 无穷远点");
    }

    #[test]
    fn scalar_mul_order_cyclic() {
        let c = Sm2Curve::params();
        // 1·G = G
        let g1 = c.scalar_mul_g_ct(&U256::ONE);
        let g = c.generator();
        assert_eq!(g1.x, g.x);
        assert_eq!(g1.y, g.y);
        // 2·G == double(G)
        let two = U256::new(2, 0, 0, 0);
        let g2_mul = c.scalar_mul_g_ct(&two);
        let g2_dbl = c.double(&g);
        assert_eq!(g2_mul.x, g2_dbl.x);
        assert_eq!(g2_mul.y, g2_dbl.y);
        // n·G = O（群阶）——非门 fast path 用 pub 版本
        let gn = c.scalar_mul_pub_g(&c.n);
        assert!(gn.is_infinity(), "n·G = 无穷远点（阶的正确性）");
    }

    #[test]
    fn scalar_mul_associativity() {
        let c = Sm2Curve::params();
        let k1 = U256::new(1234567, 0, 0, 0);
        let k2 = U256::new(7654321, 0, 0, 0);
        // (k1+k2)·G == k1·G + k2·G
        let lhs = c.scalar_mul_g_ct(&k1.add_mod256(&k2));
        let p1 = c.scalar_mul_g_ct(&k1);
        let p2 = c.scalar_mul_g_ct(&k2);
        let rhs = c.add(&p1, &p2);
        assert_eq!(lhs.x, rhs.x, "点加分配律 x");
        assert_eq!(lhs.y, rhs.y, "点加分配律 y");
    }

    #[test]
    fn scalar_mul_variants_agree() {
        // 三种 scalar_mul 实现对同一 k 必须一致（非常量时间/常量时间/8bit 表）
        let c = Sm2Curve::params();
        let k = U256::new(0x123456789abcdef0, 0xfedcba9876543210, 42, 7);
        let g = c.generator();
        let a = c.scalar_mul(&k, &g);
        let b = c.scalar_mul_g_ct(&k);
        let d = c.scalar_mul_g_8bit_ct(&k);
        let e = c.scalar_mul_g_8bit_ct_linear(&k);
        assert_eq!(a.x, b.x);
        assert_eq!(b.x, d.x);
        assert_eq!(d.x, e.x, "四种标量乘实现一致");
        assert_eq!(a.y, e.y);
    }

    #[test]
    fn uncompressed_bytes_roundtrip() {
        let c = Sm2Curve::params();
        let g = c.generator();
        let bytes = g.to_uncompressed_bytes();
        assert_eq!(bytes[0], 0x04, "未压缩前缀 0x04");
        let back = EcPoint::from_uncompressed_bytes(&bytes, c.p).unwrap();
        assert_eq!(back.x, g.x);
        assert_eq!(back.y, g.y);

        // 无穷远点序列化为全零约定？读实现——先验证不 panic 且可判定
        let inf = EcPoint::infinity(c.p);
        let ib = inf.to_uncompressed_bytes();
        let _ = EcPoint::from_uncompressed_bytes(&ib, c.p);
    }

    #[test]
    fn from_bytes_rejects_bad_input() {
        let c = Sm2Curve::params();
        // 错误前缀
        let mut bytes = [0x02u8; 65];
        bytes[0] = 0x07;
        assert!(EcPoint::from_uncompressed_bytes(&bytes, c.p).is_err());
        // 长度不符
        assert!(EcPoint::from_uncompressed_bytes(&[0x04; 10], c.p).is_err());
    }

    #[test]
    fn select_mask_branchless() {
        let c = Sm2Curve::params();
        let g = c.generator();
        let g2 = c.double(&g);
        // mask=全1选 a，mask=0选 b
        let pick_a = EcPoint::select(&g, &g2, u64::MAX);
        assert_eq!(pick_a.x, g.x);
        let pick_b = EcPoint::select(&g, &g2, 0);
        assert_eq!(pick_b.x, g2.x);
    }
}
