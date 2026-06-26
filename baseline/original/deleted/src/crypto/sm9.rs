/// SM9 鍩轰簬鏍囪瘑鐨勫瘑鐮佺畻娉?鈥?绾?Rust 鏍囧噯瀹炵幇
///
/// 鍩轰簬 GM/T 0044-2025 鍥藉鏍囧噯
/// - 鍩轰簬鏍囪瘑鐨勬暟瀛楃鍚嶏紙鏃犻渶璇佷功锛?/// - 鍩轰簬鏍囪瘑鐨勫瘑閽ュ皝瑁?瑙ｅ皝
/// - 鍩轰簬鏍囪瘑鐨勫瘑閽ヤ氦鎹?///
/// 鏁板鍩虹锛氭き鍦嗘洸绾夸笂鐨?Tate 閰嶅
/// 鏇茬嚎锛歽虏 = x鲁 + b (mod p)锛屽祵鍏ユ鏁?k=12
/// 閰嶅锛歟(P, Q) 鈭?GT锛團p12 鐩爣缇わ級
use super::big_int::{U256, U512};
use super::ec::{EcPoint, Sm9Curve};
use super::field::{Fp, Fp12, Fp2, Fp6};
use super::rng;
use super::sm3::Sm3Hash;

/// SM9 涓诲瘑閽ワ紙KGC 鈥?瀵嗛挜鐢熸垚涓績锛?#[derive(Debug)]
pub struct Sm9MasterKey {
    pub master_public: EcPoint,
    pub master_private: U256,
    curve: Sm9Curve,
}

impl Sm9MasterKey {
    /// 鐢熸垚鏂扮殑 SM9 涓诲瘑閽ュ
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

            // 涓诲叕閽?Ppub = [ks]路G
            let ppub = scalar_mul_ec(&ks, &g, &curve);

            return Self {
                master_public: ppub,
                master_private: ks,
                curve: Sm9Curve::params(),
            };
        }
    }

    /// 涓虹敤鎴锋爣璇嗙敓鎴愮閽?    /// dB = [(ks + h1)^{-1} mod n] 路 G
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

        // dB = [t2]路G
        let private_point = scalar_mul_ec(&t2, &g, curve);

        Sm9UserKey {
            user_id: id.to_vec(),
            private_key: private_point,
            private_scalar: t2,
            master_public: self.master_public,
        }
    }

    /// 浠庡瓧鑺傛仮澶嶄富瀵嗛挜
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

/// SM9 鐢ㄦ埛绉侀挜
#[derive(Debug, Clone)]
pub struct Sm9UserKey {
    pub user_id: Vec<u8>,
    /// 绉侀挜鐐?dB锛堟き鍦嗘洸绾夸笂鐨勭偣锛?    pub private_key: EcPoint,
    /// 绉侀挜鏍囬噺 t2 = (ks + h1)^{-1} mod n锛堢敤浜庡瘑閽ヨВ灏佺瓑杩愮畻锛?    #[allow(dead_code)]
    private_scalar: U256,
    /// 涓诲叕閽ュ紩鐢?    pub master_public: EcPoint,
}

/// SM9 绛惧悕
#[derive(Debug, Clone)]
pub struct Sm9Signature {
    pub h: U256,
    pub s: EcPoint,
}

impl Sm9Signature {
    /// 绛惧悕锛圙M/T 0044 鏍囧噯绠楁硶锛?    ///
    /// 姝ラ锛?    /// 1. 璁＄畻 g = e(P1, Ppub) 鈭?GT
    /// 2. 鐢熸垚闅忔満 r锛岃绠?w = g^r 鈭?GT
    /// 3. h = H2(M || ID || w)
    /// 4. l = (r - h) mod n
    /// 5. S = [l^{-1}] 路 dB
    pub fn sign(user_key: &Sm9UserKey, message: &[u8]) -> Self {
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // 1. g = e(P1, Ppub)
        let g_gt = tate_pairing(&g1, &user_key.master_public, &curve);

        loop {
            // 2. 鐢熸垚闅忔満鏁?r
            let mut r_bytes = [0u8; 32];
            rng::fill_random(&mut r_bytes);
            let r = U256::from_bytes_be(&r_bytes);
            if r.is_zero() || !r.lt(&curve.n) {
                continue;
            }

            // w = g^r锛圙T 涓殑鍏冪礌锛?            let w = g_gt.pow(&r);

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

            // 5. S = [l^{-1}] 路 dB
            let l_inv = l.inv_mod(&curve.n);
            let s = scalar_mul_ec(&l_inv, &user_key.private_key, &curve);

            return Self { h, s };
        }
    }

    /// 楠岀锛圙M/T 0044 鏍囧噯绠楁硶锛?    ///
    /// 姝ラ锛?    /// 1. g = e(P1, Ppub)
    /// 2. t = g^h
    /// 3. h1 = H1(ID)
    /// 4. P = [h1]路P1 + Ppub
    /// 5. u = e(S, P)
    /// 6. w' = u 路 t
    /// 7. 楠岃瘉 h == H2(ID || M || w')
    pub fn verify(master_public: &EcPoint, id: &[u8], message: &[u8], sig: &Sm9Signature) -> bool {
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // 1. g = e(P1, Ppub)
        let g_gt = tate_pairing(&g1, master_public, &curve);

        // 2. t = g^h
        let t = g_gt.pow(&sig.h);

        // 3. h1 = H1(ID)
        let h1 = hash_to_scalar(id, &curve.n);

        // 4. P = [h1]路P1 + Ppub
        let h1_g = scalar_mul_ec(&h1, &g1, &curve);
        let p_point = ec_add(&h1_g, master_public, &curve);

        // 5. u = e(S, P)
        let u = tate_pairing(&sig.s, &p_point, &curve);

        // 6. w' = u 路 t
        let w_prime = u.mul(&t);

        // 7. 楠岃瘉 h == H2(ID || M || w')
        let w_bytes = fp12_to_bytes(&w_prime);
        let h_check = hash_to_scalar(
            &[id, message, w_bytes.as_slice()].concat(),
            &curve.n,
        );

        sig.h == h_check
    }
}

/// SM9 瀵嗛挜灏佽锛堝姞瀵嗭級
///
/// 姝ラ锛?/// 1. 璁＄畻 g = e(P1, Ppub)
/// 2. 鐢熸垚闅忔満 r锛孯 = [r]路P1
/// 3. w = g^r
/// 4. K = KDF(w || ID, klen)
/// 5. 杈撳嚭 (K, R 鐨勭紪鐮?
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

        // 2. R = [r]路P1
        let r_point = scalar_mul_ec(&r, &g1, &curve);

        // 3. w = g^r
        let w = g_gt.pow(&r);

        // 4. K = KDF(w || ID, klen)
        let w_bytes = fp12_to_bytes(&w);
        let kdf_input = [w_bytes.as_slice(), id].concat();
        let key = kdf(&kdf_input, key_length);

        // 5. 灏佽鏁版嵁 = R 鐨勭紪鐮侊紙65 瀛楄妭锛?        let mut encapsulation = Vec::with_capacity(65);
        encapsulation.push(0x04);
        encapsulation.extend_from_slice(&r_point.x.v.to_bytes_be());
        encapsulation.extend_from_slice(&r_point.y.v.to_bytes_be());

        return (key, encapsulation);
    }
}

/// SM9 瀵嗛挜瑙ｅ皝锛堣В瀵嗭級
///
/// 姝ラ锛?/// 1. 瑙ｆ瀽 R
/// 2. w' = e(dB, R)  锛坉B 鏄敤鎴风閽ョ偣锛?/// 3. K = KDF(w' || ID, klen)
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

    // 2. w' = e(dB, R)锛堜娇鐢ㄩ厤瀵硅繍绠楋級
    let w = tate_pairing(&user_key.private_key, &r_point, &curve);

    // 3. K = KDF(w || ID, klen)
    let w_bytes = fp12_to_bytes(&w);
    let kdf_input = [w_bytes.as_slice(), user_key.user_id.as_slice()].concat();
    Some(kdf(&kdf_input, key_length))
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// 杈呭姪鍑芥暟
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
/// 灏?Fp12 鍏冪礌杞负瀛楄妭搴忓垪锛堝彇 a.a.a 鍒嗛噺锛屽嵆鏈€浣庡眰 Fp 鍊硷級
fn fp12_to_bytes(f: &Fp12) -> Vec<u8> {
    // 鏍囧噯鍋氭硶锛氬彇 GT 鍏冪礌鐨勮鑼冨寲琛ㄧず
    // 杩欓噷鍙?Fp12 鐨勭涓€涓潗鏍囷紙a.a.a锛?    f.a.a.a.v.to_bytes_be().to_vec()
}

/// 灏嗘暟鎹搱甯屼负鏍囬噺锛坢od n锛夛紝浣跨敤 SM3
fn hash_to_scalar(data: &[u8], n: &U256) -> U256 {
    let hash = Sm3Hash::hash(data);
    let h = U256::from_bytes_be(&hash);
    // h mod n锛氫娇鐢?U512 mod_reduce
    h.mul_wide(&U256::ONE).mod_reduce(n)
}

/// KDF锛堝瘑閽ユ淳鐢熷嚱鏁帮紝鍩轰簬 SM3锛岀鍚?GM/T 0044 鏍囧噯锛?fn kdf(z: &[u8], klen: usize) -> Vec<u8> {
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

/// 妞渾鏇茬嚎鏍囬噺涔樻硶锛坉ouble-and-add锛?pub fn scalar_mul_ec(k: &U256, p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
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

/// SM9 鏍囬噺涔樻硶锛堜娇鐢ㄩ粯璁ゆ洸绾垮弬鏁帮紝渚涘閮?CPU 鍥為€€浣跨敤锛?pub fn scalar_mul_ec_public(k: &U256, p: &EcPoint) -> EcPoint {
    scalar_mul_ec(k, p, &Sm9Curve::params())
}

/// 鐐瑰姞娉?fn ec_add(p1: &EcPoint, p2: &EcPoint, curve: &Sm9Curve) -> EcPoint {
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

/// 鐐瑰€嶄箻
fn ec_double(p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    if p.is_infinity() {
        return *p;
    }
    if p.y.is_zero() {
        return EcPoint::infinity(curve.p);
    }
    // SM9 鏇茬嚎 a = 0锛屾墍浠?3x虏 + a = 3x虏
    let three = Fp::new(U256::new(3, 0, 0, 0), curve.p);
    let two = Fp::new(U256::new(2, 0, 0, 0), curve.p);
    let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());
    let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
    let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);
    EcPoint::new(x3, y3)
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// Tate 閰嶅瀹炵幇
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
/// Tate 閰嶅锛圙M/T 0044 鏍囧噯锛?///
/// e(P, Q) = f_{n,P}(Q)^{(p^k - 1)/n}
///
/// 姝ラ锛?/// 1. Miller Loop锛氳绠?f_{n,P}(Q) 鈭?Fp12
///    浣跨敤鏍囧噯 Miller 绠楁硶锛屽惈绾垮嚱鏁?l(Q) 鍜屽瀭鐩寸嚎鍑芥暟 v(Q) 鐨勯櫎娉?/// 2. Final Exponentiation锛歠^{(p^12 - 1)/n}
///    = (f^(p^6-1))^(p^2+1) 路 f^((p^4-p^2+1)/n)
pub fn tate_pairing(p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop(p, q, &curve.n, curve);
    let p_val = curve.p;

    if f.is_zero() {
        return Fp12::one(p_val);
    }

    // 鈹€鈹€ Final Exponentiation: f^{(p^12 - 1)/n} 鈹€鈹€
    // 鍒嗚В涓轰笁姝ワ細
    //   (1) f^(p^6 - 1) = conj(f) / f锛坋asy part 1锛?    //   (2) t1^(p^2 + 1) = t1^(p^2) 路 t1  锛坋asy part 2锛?    //   (3) t2^((p^4 - p^2 + 1)/n)         锛坔ard part锛?
    // 绮剧‘璁＄畻 (p^4 - p^2 + 1)/n锛屼娇鐢?U512 閬垮厤澶ф暟婧㈠嚭
    let p_u512 = U512::from_u256(U256::ZERO, p_val);
    let p2_u512 = p_u512.mul_wide(&p_u512).1;                    // p^2
    let p4_u512 = p2_u512.mul_wide(&p2_u512).1;                   // p^4
    let exp_num = p4_u512.sub(&p2_u512).add(&U512::ONE);          // p^4 - p^2 + 1
    let (exp_u512, _) = exp_num.div_rem(&curve.n);

    // 纭繚鎸囨暟鍦?U256 鑼冨洿鍐?    let exp_u256 = U256::new(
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

    // Step 2: t2 = t1^(p^2 + 1) = t1^(p^2) 路 t1
    let t1_p2 = t1.pow(&p2_u256);
    let t2 = t1_p2.mul(&t1);

    // Step 3: t2^((p^4 - p^2 + 1)/n)
    t2.pow(&exp_u256)
}

/// Miller Loop 绠楁硶锛堟爣鍑嗗疄鐜帮紝鍚瀭鐩寸嚎鍑芥暟闄ゆ硶锛?///
/// 璁＄畻 f_{n,P}(Q)锛屽叾涓?n 鏄洸绾块樁锛孭 鍜?Q 閮芥槸 G1 涓婄殑鐐广€?///
/// 鏍囧噯 Miller 绠楁硶锛?///   f = 1, V = P
///   for i in bits(n) from MSB-1 to 0:
///     f = f虏 路 l_{V,V}(Q) / v_{2V}(Q)    鈫?鍚瀭鐩寸嚎闄ゆ硶
///     V = 2V
///     if bit_i == 1:
///       f = f 路 l_{V,P}(Q) / v_{V+P}(Q)  鈫?鍚瀭鐩寸嚎闄ゆ硶
fn miller_loop(p: &EcPoint, q: &EcPoint, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    // 浠?n 鐨勬楂樹綅寮€濮嬫壂鎻忥紙璺宠繃鏈€楂樹綅 1锛?    let bits = bits_of(n);
    let n_bits = bits.len();

    for i in (0..n_bits.saturating_sub(1)).rev() {
        // Double step: f = f虏 路 l_{V,V}(Q) / v_{2V}(Q)
        f = f.sqr();
        let (l, v2) = double_and_line(&v, q, curve);
        let v_line = vertical_line(&v2, q, p_val);
        f = f.mul(&l).mul(&v_line.inv());
        v = v2;

        // Add step (if bit is 1): f = f 路 l_{V,P}(Q) / v_{V+P}(Q)
        if bits[i] {
            let (l, v_new) = add_and_line(&v, p, q, curve);
            let v_line = vertical_line(&v_new, q, p_val);
            f = f.mul(&l).mul(&v_line.inv());
            v = v_new;
        }
    }

    f
}

/// 灏?U256 鐨勪綅琛ㄧず涓?bool 鏁扮粍锛堜粠鏈€楂樹綅鍒版渶浣庝綅锛岃烦杩囧墠瀵奸浂锛?fn bits_of(n: &U256) -> Vec<bool> {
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

/// 鍨傜洿绾垮嚱鏁?v_X(Q) = xQ - xX
///
/// 閫氳繃鐐?X 鐨勫瀭鐩寸嚎鍦?Q 澶勭殑姹傚€笺€?/// 缂栫爜涓?Fp12 鍏冪礌锛堟斁鍦ㄦ渶浣庝綅 a.a.a锛夈€?fn vertical_line(x: &EcPoint, q: &EcPoint, p: U256) -> Fp12 {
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

/// 鐐瑰€嶄箻 + 璁＄畻鍒囩嚎鏂圭▼鍦?Q 澶勭殑姹傚€?///
/// 杩斿洖 (l(Q), 2V)
///
/// 鍒囩嚎鏂圭▼锛圫M9 鏇茬嚎 a=0锛夛細
///   鏂滅巼 位 = 3x虏/(2y)
///   鍒囩嚎 l(x,y) = (y - yV) - 位(x - xV) = 位路(xQ - xV) - (yQ - yV)
fn double_and_line(v: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
    let p_val = curve.p;

    if v.is_infinity() || v.y.is_zero() {
        return (Fp12::one(p_val), ec_double(v, curve));
    }

    // 位 = 3x虏/(2y) 鈥?SM9 鏇茬嚎 a=0
    let three = Fp::new(U256::new(3, 0, 0, 0), p_val);
    let two = Fp::new(U256::new(2, 0, 0, 0), p_val);
    let lambda = v.x.sqr().mul(&three).mul(&two.mul(&v.y).inv());

    // x2 = 位虏 - 2x
    let x2 = lambda.sqr().sub(&v.x).sub(&v.x);
    // y2 = 位(x - x2) - y
    let y2 = lambda.mul(&v.x.sub(&x2)).sub(&v.y);
    let v2 = EcPoint::new(x2, y2);

    // 鍒囩嚎 l(Q) = 位路(xQ - xV) - (yQ - yV)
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

/// 鐐瑰姞娉?+ 璁＄畻鍓茬嚎鏂圭▼鍦?Q 澶勭殑姹傚€?///
/// 杩斿洖 (l(Q), V+P)
///
/// 鍓茬嚎鏂圭▼锛?///   鏂滅巼 位 = (yP - yV)/(xP - xV)
///   l(Q) = 位路(xQ - xV) - (yQ - yV)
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

    // l(Q) = 位路(xQ - xV) - (yQ - yV)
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

/// GPU 鎵归噺 Tate 閰嶅锛坰tub锛?#[cfg(feature = "gpu")]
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

/// GPU 鎵归噺绛惧悕楠岃瘉锛坰tub锛?#[cfg(feature = "gpu")]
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
