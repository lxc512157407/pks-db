/// SM2 妞渾鏇茬嚎鍏挜瀵嗙爜绠楁硶 鈥?绾?Rust 鑷爺瀹炵幇
///
/// 鍩轰簬 GB/T 32918.1~5-2016/2017 鍥藉鏍囧噯
/// - 鏁板瓧绛惧悕锛圥art 2锛?/// - 瀵嗛挜浜ゆ崲锛圥art 3锛?/// - 鍏挜鍔犲瘑锛圥art 4锛?///
/// 渚濊禆锛歜ig_int銆乫ield銆乪c銆乻m3锛堝叏閮ㄨ嚜鐮旓級

use super::big_int::U256;
use super::ec::{EcPoint, Sm2Curve};
use super::rng;
use super::sm3::Sm3Hash;

/// SM2 瀵嗛挜瀵?#[derive(Debug)]
pub struct Sm2KeyPair {
    pub private_key: U256,
    pub public_key: EcPoint,
}

impl Sm2KeyPair {
    /// 鐢熸垚鏂扮殑 SM2 瀵嗛挜瀵?    pub fn generate() -> Self {
        let curve = Sm2Curve::params();
        let g = curve.generator();

        // 鐢熸垚闅忔満绉侀挜 d 鈭?[1, n-1]
        let mut key_bytes = [0u8; 32];
        loop {
            rng::fill_random(&mut key_bytes);
            let d = U256::from_bytes_be(&key_bytes);
            if !d.is_zero() && d.lt(&curve.n) {
                let pk = curve.scalar_mul(&d, &g);
                return Self { private_key: d, public_key: pk };
            }
        }
    }

    /// 浠庣閽ュ瓧鑺傛仮澶嶅瘑閽ュ
    pub fn from_private_key(bytes: &[u8]) -> Self {
        let curve = Sm2Curve::params();
        let d = U256::from_bytes_be(bytes);
        let pk = curve.scalar_mul(&d, &curve.generator());
        Self { private_key: d, public_key: pk }
    }

    /// 瀵煎嚭绉侀挜锛?2 瀛楄妭锛?    pub fn export_private_key(&self) -> [u8; 32] {
        self.private_key.to_bytes_be()
    }

    /// 瀵煎嚭鍏挜锛?5 瀛楄妭锛?4 || x || y锛?    pub fn export_public_key(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(65);
        out.push(0x04); // 闈炲帇缂╂牸寮?        out.extend_from_slice(&self.public_key.x.v.to_bytes_be());
        out.extend_from_slice(&self.public_key.y.v.to_bytes_be());
        out
    }
}

/// 榛樿鐢ㄦ埛鏍囪瘑
const DEFAULT_ID: &[u8] = b"1234567890ABCDEF";

/// 璁＄畻鐢ㄦ埛鏍囪瘑鏉傚噾鍊?ZA
/// ZA = SM3(ENTL || ID || a || b || Gx || Gy || Px || Py)
pub fn compute_za(public_key: &EcPoint, id: &[u8]) -> [u8; 32] {
    let curve = Sm2Curve::params();
    let entl = ((id.len() * 8) as u16).to_be_bytes();

    let mut hasher = Sm3Hash::new();
    hasher.update(&entl);
    hasher.update(id);
    hasher.update(&curve.a.to_bytes_be());
    hasher.update(&curve.b.to_bytes_be());
    hasher.update(&curve.gx.to_bytes_be());
    hasher.update(&curve.gy.to_bytes_be());
    hasher.update(&public_key.x.v.to_bytes_be());
    hasher.update(&public_key.y.v.to_bytes_be());
    hasher.finalize()
}

/// SM2 鏁板瓧绛惧悕
#[derive(Debug, Clone)]
pub struct Sm2Signature {
    pub r: U256,
    pub s: U256,
}

impl Sm2Signature {
    /// 绛惧悕
    pub fn sign(keypair: &Sm2KeyPair, message: &[u8]) -> Self {
        Self::sign_with_id(keypair, message, DEFAULT_ID)
    }

    /// 甯︾敤鎴锋爣璇嗙殑绛惧悕
    pub fn sign_with_id(keypair: &Sm2KeyPair, message: &[u8], id: &[u8]) -> Self {
        let curve = Sm2Curve::params();
        let g = curve.generator();

        // ZA = SM3(ENTL || ID || a || b || Gx || Gy || Px || Py)
        let za = compute_za(&keypair.public_key, id);

        // e = SM3(ZA || M)
        let mut hasher = Sm3Hash::new();
        hasher.update(&za);
        hasher.update(message);
        let e_hash = hasher.finalize();
        let e = U256::from_bytes_be(&e_hash);

        loop {
            // 鐢熸垚闅忔満鏁?k 鈭?[1, n-1]
            let mut k_bytes = [0u8; 32];
            rng::fill_random(&mut k_bytes);
            let k = U256::from_bytes_be(&k_bytes);
            if k.is_zero() || !k.lt(&curve.n) { continue; }

            // (x1, y1) = kG
            let point = curve.scalar_mul(&k, &g);
            let x1 = point.x.v;

            // r = (e + x1) mod n
            let r = e.add_mod(&x1, &curve.n);
            if r.is_zero() { continue; }

            let r_plus_d = r.add_mod(&keypair.private_key, &curve.n);
            if r_plus_d.is_zero() { continue; }

            // s = ((1 + d)^(-1) * (k - r*d)) mod n
            let one_plus_d = U256::ONE.add_mod(&keypair.private_key, &curve.n);
            let one_plus_d_inv = one_plus_d.inv_mod(&curve.n);
            let r_times_d = r.mul_mod(&keypair.private_key, &curve.n);
            let k_minus_rd = k.sub_mod(&r_times_d, &curve.n);
            let s = one_plus_d_inv.mul_mod(&k_minus_rd, &curve.n);
            if s.is_zero() { continue; }

            return Self { r, s };
        }
    }

    /// 楠岀
    pub fn verify(public_key: &EcPoint, message: &[u8], sig: &Sm2Signature) -> bool {
        Self::verify_with_id(public_key, message, sig, DEFAULT_ID)
    }

    /// 甯︾敤鎴锋爣璇嗙殑楠岀
    pub fn verify_with_id(public_key: &EcPoint, message: &[u8], sig: &Sm2Signature, id: &[u8]) -> bool {
        let curve = Sm2Curve::params();

        // 妫€鏌?r, s 鈭?[1, n-1]
        if sig.r.is_zero() || sig.s.is_zero() { return false; }
        if !sig.r.lt(&curve.n) || !sig.s.lt(&curve.n) { return false; }

        // ZA
        let za = compute_za(public_key, id);

        // e = SM3(ZA || M)
        let mut hasher = Sm3Hash::new();
        hasher.update(&za);
        hasher.update(message);
        let e_hash = hasher.finalize();
        let e = U256::from_bytes_be(&e_hash);

        // t = (r + s) mod n
        let t = sig.r.add_mod(&sig.s, &curve.n);
        if t.is_zero() { return false; }

        // (x1, y1) = sG + tP
        let g = curve.generator();
        let sg = curve.scalar_mul(&sig.s, &g);
        let tp = curve.scalar_mul(&t, public_key);
        let point = curve.add(&sg, &tp);

        if point.is_infinity() { return false; }

        // 楠岃瘉 r == (e + x1) mod n
        let expected_r = e.add_mod(&point.x.v, &curve.n);
        sig.r == expected_r
    }

    /// 杞负瀛楄妭锛坮 || s锛屽悇 32 瀛楄妭锛?    pub fn to_bytes(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        out[..32].copy_from_slice(&self.r.to_bytes_be());
        out[32..].copy_from_slice(&self.s.to_bytes_be());
        out
    }

    /// 浠庡瓧鑺傝В鏋?    pub fn from_bytes(bytes: &[u8; 64]) -> Self {
        Self {
            r: U256::from_bytes_be(&bytes[..32]),
            s: U256::from_bytes_be(&bytes[32..]),
        }
    }
}

/// SM2 鍏挜鍔犲瘑
pub fn sm2_encrypt(public_key: &EcPoint, plaintext: &[u8]) -> Vec<u8> {
    let curve = Sm2Curve::params();
    let g = curve.generator();

    loop {
        // 鐢熸垚闅忔満鏁?k
        let mut k_bytes = [0u8; 32];
        rng::fill_random(&mut k_bytes);
        let k = U256::from_bytes_be(&k_bytes);
        if k.is_zero() || !k.lt(&curve.n) { continue; }

        // C1 = kG
        let c1 = curve.scalar_mul(&k, &g);

        // S = kP锛堝叡浜偣锛?        let s = curve.scalar_mul(&k, public_key);

        // KDF(Sx || Sy, klen) 娲剧敓瀵嗛挜
        let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
        let key_bytes = kdf(&kdf_input, plaintext.len());

        // C2 = plaintext 鈯?key_bytes
        let c2: Vec<u8> = plaintext.iter().zip(key_bytes.iter())
            .map(|(p, k)| p ^ k)
            .collect();

        // C3 = SM3(Sx || plaintext || Sy)
        let mut hasher = Sm3Hash::new();
        hasher.update(&s.x.v.to_bytes_be());
        hasher.update(plaintext);
        hasher.update(&s.y.v.to_bytes_be());
        let c3 = hasher.finalize();

        // 杈撳嚭锛欳1(65瀛楄妭) || C3(32瀛楄妭) || C2
        let mut result = Vec::with_capacity(65 + 32 + c2.len());
        result.push(0x04);
        result.extend_from_slice(&c1.x.v.to_bytes_be());
        result.extend_from_slice(&c1.y.v.to_bytes_be());
        result.extend_from_slice(&c3);
        result.extend_from_slice(&c2);
        return result;
    }
}

/// SM2 绉侀挜瑙ｅ瘑
pub fn sm2_decrypt(keypair: &Sm2KeyPair, ciphertext: &[u8]) -> Option<Vec<u8>> {
    if ciphertext.len() < 65 + 32 + 1 { return None; }
    if ciphertext[0] != 0x04 { return None; }

    let curve = Sm2Curve::params();

    // 瑙ｆ瀽 C1
    let c1_x = U256::from_bytes_be(&ciphertext[1..33]);
    let c1_y = U256::from_bytes_be(&ciphertext[33..65]);
    let c1 = EcPoint::new(
        super::field::Fp::new(c1_x, curve.p),
        super::field::Fp::new(c1_y, curve.p),
    );

    // S = d * C1
    let s = curve.scalar_mul(&keypair.private_key, &c1);

    // 瑙ｆ瀽 C3 鍜?C2
    let c3 = &ciphertext[65..97];
    let c2 = &ciphertext[97..];

    // KDF(Sx || Sy, klen)
    let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
    let key_bytes = kdf(&kdf_input, c2.len());

    // 瑙ｅ瘑
    let plaintext: Vec<u8> = c2.iter().zip(key_bytes.iter())
        .map(|(c, k)| c ^ k)
        .collect();

    // 楠岃瘉 C3
    let mut hasher = Sm3Hash::new();
    hasher.update(&s.x.v.to_bytes_be());
    hasher.update(&plaintext);
    hasher.update(&s.y.v.to_bytes_be());
    let computed_c3 = hasher.finalize();

    if computed_c3.as_slice() == c3 {
        Some(plaintext)
    } else {
        None
    }
}

/// KDF锛堝瘑閽ユ淳鐢熷嚱鏁帮紝鍩轰簬 SM3锛?fn kdf(z: &[u8], klen: usize) -> Vec<u8> {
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

/// SM2 瀵嗛挜浜ゆ崲锛堢畝鍖栫増 ECDH锛?pub fn sm2_ecdh(keypair: &Sm2KeyPair, peer_public: &EcPoint) -> [u8; 32] {
    let curve = Sm2Curve::params();
    let shared = curve.scalar_mul(&keypair.private_key, peer_public);
    // 鐢?SM3 鍝堝笇鍏变韩鐐逛綔涓轰細璇濆瘑閽?    let mut hasher = Sm3Hash::new();
    hasher.update(&shared.x.v.to_bytes_be());
    hasher.update(&shared.y.v.to_bytes_be());
    hasher.finalize()
}

/// GPU 鎵归噺绛惧悕楠岃瘉锛坰tub锛?#[cfg(feature = "gpu")]
pub fn gpu_batch_verify(public_keys: &[EcPoint], messages: &[&[u8]], signatures: &[Sm2Signature]) -> Vec<bool> {
    public_keys.iter().zip(messages.iter()).zip(signatures.iter())
        .map(|((pk, msg), sig)| Sm2Signature::verify(pk, msg, sig))
        .collect()
}

#[cfg(test)]
#[path = "sm2_tests.rs"]
mod sm2_tests;
