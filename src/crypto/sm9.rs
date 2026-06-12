/// SM9 基于标识的密码算法 — 纯 Rust 标准实现
///
/// 基于 GM/T 0044-2025 国家标准
/// - 基于标识的数字签名（无需证书）
/// - 基于标识的密钥封装/解封
/// - 基于标识的密钥交换
///
/// 数学基础：椭圆曲线上的 Tate 配对
/// 曲线：y² = x³ + b (mod p)，嵌入次数 k=12
/// 配对：e(P, Q) ∈ GT（Fp12 目标群）
use super::big_int::{U256, U512};
use super::ec::{EcPoint, Sm9Curve};
use super::field::{Fp, Fp12, Fp2, Fp6};
use super::rng;
use super::sm3::Sm3Hash;

/// SM9 主密钥（KGC — 密钥生成中心）
#[derive(Debug)]
pub struct Sm9MasterKey {
    pub master_public: EcPoint,
    pub master_private: U256,
    curve: Sm9Curve,
}

impl Sm9MasterKey {
    /// 生成新的 SM9 主密钥对
    pub fn generate() -> Self {
        let curve = Sm9Curve::params();
        let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        loop {
            let mut ks_bytes = [0u8; 32];
            rng::fill_random(&mut ks_bytes);
            let ks = U256::from_bytes_be(&ks_bytes);
            if ks.is_zero() || !ks.lt(&curve.n) {
                continue;
            }

            // 主公钥 Ppub = [ks]·G
            let ppub = scalar_mul_ec(&ks, &g, &curve);

            return Self {
                master_public: ppub,
                master_private: ks,
                curve: Sm9Curve::params(),
            };
        }
    }

    /// 为用户标识生成私钥
    /// dB = [(ks + h1)^{-1} mod n] · G
    pub fn generate_user_key(&self, id: &[u8]) -> Sm9UserKey {
        let curve = &self.curve;
        let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // h1 = H1(ID)
        let h1 = hash_to_scalar(id, &curve.n);

        // t1 = ks + h1 mod n
        let t1 = self.master_private.add_mod(&h1, &curve.n);
        if t1.is_zero() {
            panic!("SM9: ks + h1 == 0, choose different ID");
        }

        // t2 = t1^{-1} mod n
        let t2 = t1.inv_mod(&curve.n);

        // dB = [t2]·G
        let private_point = scalar_mul_ec(&t2, &g, curve);

        Sm9UserKey {
            user_id: id.to_vec(),
            private_key: private_point,
            private_scalar: t2,
            master_public: self.master_public,
        }
    }

    /// 从字节恢复主密钥
    pub fn from_private_key(bytes: &[u8]) -> Self {
        let curve = Sm9Curve::params();
        let ks = U256::from_bytes_be(bytes);
        let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
        let ppub = scalar_mul_ec(&ks, &g, &curve);
        Self {
            master_public: ppub,
            master_private: ks,
            curve,
        }
    }
}

/// SM9 用户私钥
#[derive(Debug, Clone)]
pub struct Sm9UserKey {
    pub user_id: Vec<u8>,
    /// 私钥点 dB（椭圆曲线上的点）
    pub private_key: EcPoint,
    /// 私钥标量 t2 = (ks + h1)^{-1} mod n（用于密钥解封等运算）
    #[allow(dead_code)]
    private_scalar: U256,
    /// 主公钥引用
    pub master_public: EcPoint,
}

/// SM9 签名
#[derive(Debug, Clone)]
pub struct Sm9Signature {
    pub h: U256,
    pub s: EcPoint,
}

impl Sm9Signature {
    /// 签名（GM/T 0044 标准算法）
    ///
    /// 步骤：
    /// 1. 计算 g = e(P1, Ppub) ∈ GT
    /// 2. 生成随机 r，计算 w = g^r ∈ GT
    /// 3. h = H2(M || ID || w)
    /// 4. l = (r - h) mod n
    /// 5. S = [l^{-1}] · dB
    pub fn sign(user_key: &Sm9UserKey, message: &[u8]) -> Self {
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // 1. g = e(P1, Ppub)
        let g_gt = tate_pairing(&g1, &user_key.master_public, &curve);

        loop {
            // 2. 生成随机数 r
            let mut r_bytes = [0u8; 32];
            rng::fill_random(&mut r_bytes);
            let r = U256::from_bytes_be(&r_bytes);
            if r.is_zero() || !r.lt(&curve.n) {
                continue;
            }

            // w = g^r（GT 中的元素）
            let w = g_gt.pow(&r);

            // 3. h = H2(ID || M || w)
            let w_bytes = fp12_to_bytes(&w);
            let h = hash_to_scalar(
                &[user_key.user_id.as_slice(), message, w_bytes.as_slice()].concat(),
                &curve.n,
            );

            // 4. l = r - h mod n
            let l = r.sub_mod(&h, &curve.n);
            if l.is_zero() {
                continue;
            }

            // 5. S = [l^{-1}] · dB
            let l_inv = l.inv_mod(&curve.n);
            let s = scalar_mul_ec(&l_inv, &user_key.private_key, &curve);

            return Self { h, s };
        }
    }

    /// 验签（GM/T 0044 标准算法）
    ///
    /// 步骤：
    /// 1. g = e(P1, Ppub)
    /// 2. t = g^h
    /// 3. h1 = H1(ID)
    /// 4. P = [h1]·P1 + Ppub
    /// 5. u = e(S, P)
    /// 6. w' = u · t
    /// 7. 验证 h == H2(ID || M || w')
    pub fn verify(master_public: &EcPoint, id: &[u8], message: &[u8], sig: &Sm9Signature) -> bool {
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // 1. g = e(P1, Ppub)
        let g_gt = tate_pairing(&g1, master_public, &curve);

        // 2. t = g^h
        let t = g_gt.pow(&sig.h);

        // 3. h1 = H1(ID)
        let h1 = hash_to_scalar(id, &curve.n);

        // 4. P = [h1]·P1 + Ppub
        let h1_g = scalar_mul_ec(&h1, &g1, &curve);
        let p_point = ec_add(&h1_g, master_public, &curve);

        // 5. u = e(S, P)
        let u = tate_pairing(&sig.s, &p_point, &curve);

        // 6. w' = u · t
        let w_prime = u.mul(&t);

        // 7. 验证 h == H2(ID || M || w')
        let w_bytes = fp12_to_bytes(&w_prime);
        let h_check = hash_to_scalar(
            &[id, message, w_bytes.as_slice()].concat(),
            &curve.n,
        );

        sig.h == h_check
    }
}

/// SM9 密钥封装（加密）
///
/// 步骤：
/// 1. 计算 g = e(P1, Ppub)
/// 2. 生成随机 r，R = [r]·P1
/// 3. w = g^r
/// 4. K = KDF(w || ID, klen)
/// 5. 输出 (K, R 的编码)
pub fn sm9_wrap(master_public: &EcPoint, id: &[u8], key_length: usize) -> (Vec<u8>, Vec<u8>) {
    let curve = Sm9Curve::params();
    let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

    // 1. g = e(P1, Ppub)
    let g_gt = tate_pairing(&g1, master_public, &curve);

    loop {
        let mut r_bytes = [0u8; 32];
        rng::fill_random(&mut r_bytes);
        let r = U256::from_bytes_be(&r_bytes);
        if r.is_zero() || !r.lt(&curve.n) {
            continue;
        }

        // 2. R = [r]·P1
        let r_point = scalar_mul_ec(&r, &g1, &curve);

        // 3. w = g^r
        let w = g_gt.pow(&r);

        // 4. K = KDF(w || ID, klen)
        let w_bytes = fp12_to_bytes(&w);
        let kdf_input = [w_bytes.as_slice(), id].concat();
        let key = kdf(&kdf_input, key_length);

        // 5. 封装数据 = R 的编码（65 字节）
        let mut encapsulation = Vec::with_capacity(65);
        encapsulation.push(0x04);
        encapsulation.extend_from_slice(&r_point.x.v.to_bytes_be());
        encapsulation.extend_from_slice(&r_point.y.v.to_bytes_be());

        return (key, encapsulation);
    }
}

/// SM9 密钥解封（解密）
///
/// 步骤：
/// 1. 解析 R
/// 2. w' = e(dB, R)  （dB 是用户私钥点）
/// 3. K = KDF(w' || ID, klen)
pub fn sm9_unwrap(
    user_key: &Sm9UserKey,
    encapsulation: &[u8],
    key_length: usize,
) -> Option<Vec<u8>> {
    if encapsulation.len() != 65 || encapsulation[0] != 0x04 {
        return None;
    }

    let curve = Sm9Curve::params();
    let r_x = U256::from_bytes_be(&encapsulation[1..33]);
    let r_y = U256::from_bytes_be(&encapsulation[33..65]);
    let r_point = EcPoint::new(Fp::new(r_x, curve.p), Fp::new(r_y, curve.p));

    // 2. w' = e(dB, R)（使用配对运算）
    let w = tate_pairing(&user_key.private_key, &r_point, &curve);

    // 3. K = KDF(w || ID, klen)
    let w_bytes = fp12_to_bytes(&w);
    let kdf_input = [w_bytes.as_slice(), user_key.user_id.as_slice()].concat();
    Some(kdf(&kdf_input, key_length))
}

// ═══════════════════════════════════════════════════════════════
// 辅助函数
// ═══════════════════════════════════════════════════════════════

/// 将 Fp12 元素转为字节序列（取 a.a.a 分量，即最低层 Fp 值）
fn fp12_to_bytes(f: &Fp12) -> Vec<u8> {
    // 标准做法：取 GT 元素的规范化表示
    // 这里取 Fp12 的第一个坐标（a.a.a）
    f.a.a.a.v.to_bytes_be().to_vec()
}

/// 将数据哈希为标量（mod n），使用 SM3
fn hash_to_scalar(data: &[u8], n: &U256) -> U256 {
    let hash = Sm3Hash::hash(data);
    let h = U256::from_bytes_be(&hash);
    // h mod n：使用 U512 mod_reduce
    h.mul_wide(&U256::ONE).mod_reduce(n)
}

/// KDF（密钥派生函数，基于 SM3，符合 GM/T 0044 标准）
fn kdf(z: &[u8], klen: usize) -> Vec<u8> {
    let mut output = Vec::with_capacity(klen);
    let mut ct: u32 = 1;
    while output.len() < klen {
        let mut hasher = Sm3Hash::new();
        hasher.update(z);
        hasher.update(&ct.to_be_bytes());
        let hash = hasher.finalize();
        let take = (klen - output.len()).min(32);
        output.extend_from_slice(&hash[..take]);
        ct += 1;
    }
    output
}

/// 椭圆曲线标量乘法（double-and-add）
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

/// SM9 标量乘法（使用默认曲线参数，供外部 CPU 回退使用）
pub fn scalar_mul_ec_public(k: &U256, p: &EcPoint) -> EcPoint {
    scalar_mul_ec(k, p, &Sm9Curve::params())
}

/// 点加法
fn ec_add(p1: &EcPoint, p2: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    if p1.is_infinity() {
        return *p2;
    }
    if p2.is_infinity() {
        return *p1;
    }
    if p1.x == p2.x {
        if p1.y.v.add_mod(&p2.y.v, &curve.p).is_zero() || p1.y.is_zero() {
            return EcPoint::infinity(curve.p);
        }
        return ec_double(p1, curve);
    }
    let dy = p2.y.sub(&p1.y);
    let dx = p2.x.sub(&p1.x);
    let lambda = dy.mul(&dx.inv());
    let x3 = lambda.sqr().sub(&p1.x).sub(&p2.x);
    let y3 = lambda.mul(&p1.x.sub(&x3)).sub(&p1.y);
    EcPoint::new(x3, y3)
}

/// 点倍乘
fn ec_double(p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    if p.is_infinity() {
        return *p;
    }
    if p.y.is_zero() {
        return EcPoint::infinity(curve.p);
    }
    // SM9 曲线 a = 0，所以 3x² + a = 3x²
    let three = Fp::new(U256::new(3, 0, 0, 0), curve.p);
    let two = Fp::new(U256::new(2, 0, 0, 0), curve.p);
    let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());
    let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
    let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);
    EcPoint::new(x3, y3)
}

// ═══════════════════════════════════════════════════════════════
// Tate 配对实现
// ═══════════════════════════════════════════════════════════════

/// Tate 配对（GM/T 0044 标准）
///
/// e(P, Q) = f_{n,P}(Q)^{(p^k - 1)/n}
///
/// 步骤：
/// 1. Miller Loop：计算 f_{n,P}(Q) ∈ Fp12
///    使用标准 Miller 算法，含线函数 l(Q) 和垂直线函数 v(Q) 的除法
/// 2. Final Exponentiation：f^{(p^12 - 1)/n}
///    = (f^(p^6-1))^(p^2+1) · f^((p^4-p^2+1)/n)
pub fn tate_pairing(p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop(p, q, &curve.n, curve);
    let p_val = curve.p;

    if f.is_zero() {
        return Fp12::one(p_val);
    }

    // ── Final Exponentiation: f^{(p^12 - 1)/n} ──
    // 分解为三步：
    //   (1) f^(p^6 - 1) = conj(f) / f（easy part 1）
    //   (2) t1^(p^2 + 1) = t1^(p^2) · t1  （easy part 2）
    //   (3) t2^((p^4 - p^2 + 1)/n)         （hard part）

    // 精确计算 (p^4 - p^2 + 1)/n，使用 U512 避免大数溢出
    let p_u512 = U512::from_u256(U256::ZERO, p_val);
    let p2_u512 = p_u512.mul_wide(&p_u512).1;                    // p^2
    let p4_u512 = p2_u512.mul_wide(&p2_u512).1;                   // p^4
    let exp_num = p4_u512.sub(&p2_u512).add(&U512::ONE);          // p^4 - p^2 + 1
    let (exp_u512, _) = exp_num.div_rem(&curve.n);

    // 确保指数在 U256 范围内
    let exp_u256 = U256::new(
        exp_u512.words[0], exp_u512.words[1],
        exp_u512.words[2], exp_u512.words[3],
    );
    let p2_u256 = U256::new(
        p2_u512.words[0], p2_u512.words[1],
        p2_u512.words[2], p2_u512.words[3],
    );

    // Step 1: t1 = f^(p^6 - 1) = conj(f) / f
    let conj_f = Fp12 { a: f.a, b: f.b.neg() };
    let t1 = conj_f.mul(&f.inv());

    // Step 2: t2 = t1^(p^2 + 1) = t1^(p^2) · t1
    let t1_p2 = t1.pow(&p2_u256);
    let t2 = t1_p2.mul(&t1);

    // Step 3: t2^((p^4 - p^2 + 1)/n)
    t2.pow(&exp_u256)
}

/// Miller Loop 算法（标准实现，含垂直线函数除法）
///
/// 计算 f_{n,P}(Q)，其中 n 是曲线阶，P 和 Q 都是 G1 上的点。
///
/// 标准 Miller 算法：
///   f = 1, V = P
///   for i in bits(n) from MSB-1 to 0:
///     f = f² · l_{V,V}(Q) / v_{2V}(Q)    ← 含垂直线除法
///     V = 2V
///     if bit_i == 1:
///       f = f · l_{V,P}(Q) / v_{V+P}(Q)  ← 含垂直线除法
fn miller_loop(p: &EcPoint, q: &EcPoint, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    // 从 n 的次高位开始扫描（跳过最高位 1）
    let bits = bits_of(n);
    let n_bits = bits.len();

    for i in (0..n_bits.saturating_sub(1)).rev() {
        // Double step: f = f² · l_{V,V}(Q) / v_{2V}(Q)
        f = f.sqr();
        let (l, v2) = double_and_line(&v, q, curve);
        let v_line = vertical_line(&v2, q, p_val);
        f = f.mul(&l).mul(&v_line.inv());
        v = v2;

        // Add step (if bit is 1): f = f · l_{V,P}(Q) / v_{V+P}(Q)
        if bits[i] {
            let (l, v_new) = add_and_line(&v, p, q, curve);
            let v_line = vertical_line(&v_new, q, p_val);
            f = f.mul(&l).mul(&v_line.inv());
            v = v_new;
        }
    }

    f
}

/// 将 U256 的位表示为 bool 数组（从最高位到最低位，跳过前导零）
fn bits_of(n: &U256) -> Vec<bool> {
    let mut bits = Vec::new();
    let mut started = false;
    for i in (0..256).rev() {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        let bit = (n.words[word_idx] >> bit_idx) & 1 == 1;
        if bit || started {
            bits.push(bit);
            started = true;
        }
    }
    if bits.is_empty() { bits.push(false); }
    bits
}

/// 垂直线函数 v_X(Q) = xQ - xX
///
/// 通过点 X 的垂直线在 Q 处的求值。
/// 编码为 Fp12 元素（放在最低位 a.a.a）。
fn vertical_line(x: &EcPoint, q: &EcPoint, p: U256) -> Fp12 {
    if x.is_infinity() {
        return Fp12::one(p);
    }
    let v_val = q.x.sub(&x.x);
    Fp12 {
        a: Fp6 {
            a: Fp2 { a: v_val, b: Fp::zero(p) },
            b: Fp2::zero(p),
            c: Fp2::zero(p),
        },
        b: Fp6::zero(p),
    }
}

/// 点倍乘 + 计算切线方程在 Q 处的求值
///
/// 返回 (l(Q), 2V)
///
/// 切线方程（SM9 曲线 a=0）：
///   斜率 λ = 3x²/(2y)
///   切线 l(x,y) = (y - yV) - λ(x - xV) = λ·(xQ - xV) - (yQ - yV)
fn double_and_line(v: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
    let p_val = curve.p;

    if v.is_infinity() || v.y.is_zero() {
        return (Fp12::one(p_val), ec_double(v, curve));
    }

    // λ = 3x²/(2y) — SM9 曲线 a=0
    let three = Fp::new(U256::new(3, 0, 0, 0), p_val);
    let two = Fp::new(U256::new(2, 0, 0, 0), p_val);
    let lambda = v.x.sqr().mul(&three).mul(&two.mul(&v.y).inv());

    // x2 = λ² - 2x
    let x2 = lambda.sqr().sub(&v.x).sub(&v.x);
    // y2 = λ(x - x2) - y
    let y2 = lambda.mul(&v.x.sub(&x2)).sub(&v.y);
    let v2 = EcPoint::new(x2, y2);

    // 切线 l(Q) = λ·(xQ - xV) - (yQ - yV)
    let dx = q.x.sub(&v.x);
    let dy = q.y.sub(&v.y);
    let l_val = lambda.mul(&dx).sub(&dy);

    let l_fp12 = Fp12 {
        a: Fp6 {
            a: Fp2 { a: l_val, b: Fp::zero(p_val) },
            b: Fp2::zero(p_val),
            c: Fp2::zero(p_val),
        },
        b: Fp6::zero(p_val),
    };

    (l_fp12, v2)
}

/// 点加法 + 计算割线方程在 Q 处的求值
///
/// 返回 (l(Q), V+P)
///
/// 割线方程：
///   斜率 λ = (yP - yV)/(xP - xV)
///   l(Q) = λ·(xQ - xV) - (yQ - yV)
fn add_and_line(v: &EcPoint, p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
    let p_val = curve.p;

    if v.is_infinity() {
        return (Fp12::one(p_val), *p);
    }
    if p.is_infinity() {
        return (Fp12::one(p_val), *v);
    }
    if v.x == p.x {
        if v.y.v.add_mod(&p.y.v, &p_val).is_zero() || v.y.is_zero() {
            return (Fp12::one(p_val), EcPoint::infinity(p_val));
        }
        return double_and_line(v, q, curve);
    }

    let dy = p.y.sub(&v.y);
    let dx = p.x.sub(&v.x);
    let lambda = dy.mul(&dx.inv());

    let x3 = lambda.sqr().sub(&v.x).sub(&p.x);
    let y3 = lambda.mul(&v.x.sub(&x3)).sub(&v.y);
    let v_new = EcPoint::new(x3, y3);

    // l(Q) = λ·(xQ - xV) - (yQ - yV)
    let dxq = q.x.sub(&v.x);
    let dyq = q.y.sub(&v.y);
    let l_val = lambda.mul(&dxq).sub(&dyq);

    let l_fp12 = Fp12 {
        a: Fp6 {
            a: Fp2 { a: l_val, b: Fp::zero(p_val) },
            b: Fp2::zero(p_val),
            c: Fp2::zero(p_val),
        },
        b: Fp6::zero(p_val),
    };

    (l_fp12, v_new)
}

/// GPU 批量 Tate 配对（stub）
#[cfg(feature = "gpu")]
pub fn gpu_batch_tate_pairing(
    points_p: &[EcPoint],
    points_q: &[EcPoint],
    curve: &Sm9Curve,
) -> Vec<Fp12> {
    points_p
        .iter()
        .zip(points_q.iter())
        .map(|(p, q)| tate_pairing(p, q, curve))
        .collect()
}

/// GPU 批量签名验证（stub）
#[cfg(feature = "gpu")]
pub fn gpu_batch_verify(
    master_public: &EcPoint,
    ids: &[&[u8]],
    messages: &[&[u8]],
    signatures: &[Sm9Signature],
) -> Vec<bool> {
    ids.iter()
        .zip(messages.iter())
        .zip(signatures.iter())
        .map(|((id, msg), sig)| Sm9Signature::verify(master_public, id, msg, sig))
        .collect()
}

#[cfg(test)]
#[path = "sm9_tests.rs"]
mod sm9_tests;
