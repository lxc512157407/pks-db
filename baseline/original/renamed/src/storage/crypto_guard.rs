/// 鍥藉瘑鍔犲瘑瀹堝崼灞?鈥?SM2/SM3/SM9 鍏ㄩ摼璺泦鎴?///
/// 鍔熻兘锛?/// - SM3: 鏁版嵁瀹屾暣鎬ф牎楠岋紙姣忚鍐欏叆鏃惰绠楀搱甯岋紝璇诲彇鏃堕獙璇侊級
/// - SM2: 鏁版嵁绛惧悕/楠岀锛堟壒閲忔暟鎹鍚嶏紝闃茬鏀癸級
/// - SM9: 鏍囪瘑鍔犲瘑锛堝熀浜庣敤鎴?ID 鐨勫瘑閽ュ皝瑁咃級
///
/// 璁捐鍘熷垯锛?/// - 閫忔槑闆嗘垚锛屼笂灞傛棤闇€鎰熺煡
/// - 鍙€夊惎鐢紙鐜鍙橀噺 PKSDB_CRYPTO_GUARD=1锛?/// - 鎬ц兘浼樺厛锛歋M3 鍝堝笇 < 1碌s/琛岋紝涓嶅奖鍝嶅啓鍏ュ悶鍚?
use crate::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use crate::crypto::sm3::Sm3Hash;
use crate::crypto::sm9::Sm9MasterKey;

/// SM3 鍝堝笇澶у皬
pub const SM3_HASH_SIZE: usize = 32;

/// SM2 绛惧悕澶у皬
pub const SM2_SIG_SIZE: usize = 64;

/// 鍥藉瘑鍔犲瘑瀹堝崼
pub struct CryptoGuard {
    /// SM2 绛惧悕瀵嗛挜瀵?    sm2_keypair: Sm2KeyPair,
    /// SM9 涓诲瘑閽?    sm9_master: Sm9MasterKey,
    /// 鏄惁鍚敤瀹屾暣鎬ф牎楠?    integrity_enabled: bool,
    /// 鏄惁鍚敤绛惧悕
    sign_enabled: bool,
}

impl CryptoGuard {
    /// 鍒涘缓鏂扮殑鍔犲瘑瀹堝崼
    pub fn new() -> Self {
        Self {
            sm2_keypair: Sm2KeyPair::generate(),
            sm9_master: Sm9MasterKey::generate(),
            integrity_enabled: true,
            sign_enabled: false,
        }
    }

    /// 浠庣幆澧冨彉閲忓垱寤猴紙PKSDB_CRYPTO_GUARD=1 鍚敤锛?    pub fn from_env() -> Option<Self> {
        if std::env::var("PKSDB_CRYPTO_GUARD").ok().as_deref() == Some("1") {
            Some(Self::new())
        } else {
            None
        }
    }

    /// 璁＄畻 SM3 鍝堝笇锛堟暟鎹畬鏁存€ф牎楠岋級
    pub fn hash_data(&self, data: &[u8]) -> [u8; SM3_HASH_SIZE] {
        Sm3Hash::hash(data)
    }

    /// 鎵归噺 SM3 鍝堝笇
    pub fn batch_hash(&self, data: &[&[u8]]) -> Vec<[u8; SM3_HASH_SIZE]> {
        Sm3Hash::batch_hash(data)
    }

    /// SM2 绛惧悕
    pub fn sign(&self, data: &[u8]) -> Sm2Signature {
        Sm2Signature::sign(&self.sm2_keypair, data)
    }

    /// SM2 楠岀
    pub fn verify(&self, data: &[u8], sig: &Sm2Signature) -> bool {
        Sm2Signature::verify(&self.sm2_keypair.public_key, data, sig)
    }

    /// 鎵归噺 SM2 绛惧悕锛圙PU 鍔犻€熸爣閲忎箻娉曪級
    ///
    /// 瀵?N 鏉℃暟鎹悓鏃剁鍚嶏紝鏍稿績鏍囬噺涔樻硶 kG 浣跨敤 GPU 骞惰璁＄畻
    pub fn batch_sign(&self, messages: &[&[u8]]) -> Vec<Sm2Signature> {
        use crate::crypto::big_int::U256;
        use crate::crypto::ec::Sm2Curve;
        use crate::crypto::rng;
        use crate::crypto::sm2::compute_za;
        use crate::storage::gpu;

        let curve = Sm2Curve::params();
        let default_id = b"1234567890ABCDEF";

        // 浣跨敤姝ｇ‘鐨?ZA 璁＄畻
        let za = compute_za(&self.sm2_keypair.public_key, default_id);

        let e_values: Vec<U256> = messages.iter().map(|msg| {
            let mut hasher = Sm3Hash::new();
            hasher.update(&za);
            hasher.update(msg);
            let e_hash = hasher.finalize();
            U256::from_bytes_be(&e_hash)
        }).collect();

        // 涓烘瘡涓鍚嶇敓鎴愰殢鏈?k锛屽苟鏀堕泦鐢ㄤ簬 GPU 鎵归噺璁＄畻
        let n = messages.len();
        let mut k_values = Vec::with_capacity(n);
        let mut k_u32_scalars = Vec::with_capacity(n * 8);
        let mut valid = vec![true; n];

        for _i in 0..n {
            let mut k_bytes = [0u8; 32];
            loop {
                rng::fill_random(&mut k_bytes);
                let k = U256::from_bytes_be(&k_bytes);
                if !k.is_zero() && k.lt(&curve.n) {
                    let mut k_u32 = [0u32; 8];
                    k.to_u32_slice(&mut k_u32);
                    k_u32_scalars.extend_from_slice(&k_u32);
                    k_values.push(k);
                    break;
                }
            }
        }

        // GPU 鎵归噺鏍囬噺涔樻硶锛歬G
        let g_u32_x = {
            let mut buf = [0u32; 8];
            curve.gx.to_u32_slice(&mut buf);
            buf
        };
        let g_u32_y = {
            let mut buf = [0u32; 8];
            curve.gy.to_u32_slice(&mut buf);
            buf
        };
        let mul_result = gpu::batch_sm2_scalar_mul(&k_u32_scalars, &g_u32_x, &g_u32_y);

        // 浠?GPU 缁撴灉缁勮绛惧悕
        let mut signatures = Vec::with_capacity(n);
        for i in 0..n {
            if valid[i] && mul_result.result_inf[i] == 0 {
                let x1 = U256::from_u32_slice(&mul_result.result_x[i * 8..(i + 1) * 8]);
                let e = &e_values[i];
                let r = e.add_mod(&x1, &curve.n);
                if r.is_zero() { valid[i] = false; continue; }

                let r_plus_d = r.add_mod(&self.sm2_keypair.private_key, &curve.n);
                if r_plus_d.is_zero() { valid[i] = false; continue; }

                let one_plus_d = U256::ONE.add_mod(&self.sm2_keypair.private_key, &curve.n);
                let one_plus_d_inv = one_plus_d.inv_mod(&curve.n);
                let r_times_d = r.mul_mod(&self.sm2_keypair.private_key, &curve.n);
                let k_minus_rd = k_values[i].sub_mod(&r_times_d, &curve.n);
                let s = one_plus_d_inv.mul_mod(&k_minus_rd, &curve.n);
                if s.is_zero() { valid[i] = false; continue; }

                signatures.push(Sm2Signature { r, s });
            }
        }

        // 瀵瑰け璐ョ殑鐢?CPU 鍥為€€
        for i in 0..n {
            if !valid[i] {
                signatures.push(Sm2Signature::sign(&self.sm2_keypair, messages[i]));
            }
        }

        signatures
    }

    /// SM9 鐢熸垚鐢ㄦ埛瀵嗛挜
    pub fn generate_user_key(&self, user_id: &[u8]) -> crate::crypto::sm9::Sm9UserKey {
        self.sm9_master.generate_user_key(user_id)
    }

    /// SM9 瀵嗛挜灏佽锛堝熀浜庣敤鎴?ID 鍔犲瘑鏁版嵁瀵嗛挜锛?    pub fn wrap_key(&self, user_id: &[u8], key_length: usize) -> (Vec<u8>, Vec<u8>) {
        crate::crypto::sm9::sm9_wrap(&self.sm9_master.master_public, user_id, key_length)
    }

    /// 鎵归噺 SM9 瀵嗛挜灏佽锛圙PU 鍔犻€?r路G 鍜?r路Ppub 鏍囬噺涔樻硶锛?    ///
    /// 瀵?N 涓敤鎴峰悓鏃跺皝瑁呭瘑閽ワ紝鏍稿績鏍囬噺涔樻硶浣跨敤 GPU 骞惰璁＄畻
    /// 杩斿洖 N 涓?(key, encapsulation) 瀵?    pub fn batch_wrap_key(&self, user_ids: &[&[u8]], key_length: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
        use crate::crypto::big_int::U256;
        use crate::crypto::ec::Sm9Curve;
        use crate::crypto::rng;
        use crate::storage::gpu;

        let curve = Sm9Curve::params();
        let n = user_ids.len();
        if n == 0 { return vec![]; }

        // 鐢熸垚 N 涓殢鏈?r
        let mut r_u32_scalars = Vec::with_capacity(n * 8);
        for _i in 0..n {
            loop {
                let mut r_bytes = [0u8; 32];
                rng::fill_random(&mut r_bytes);
                let r = U256::from_bytes_be(&r_bytes);
                if !r.is_zero() && r.lt(&curve.n) {
                    let mut r_u32 = [0u32; 8];
                    r.to_u32_slice(&mut r_u32);
                    r_u32_scalars.extend_from_slice(&r_u32);
                    break;
                }
            }
        }

        // 鍩虹偣 G 鐨?u32 琛ㄧず
        let g_u32_x = { let mut buf = [0u32; 8]; curve.gx.to_u32_slice(&mut buf); buf };
        let g_u32_y = { let mut buf = [0u32; 8]; curve.gy.to_u32_slice(&mut buf); buf };

        // 涓诲叕閽?Ppub 鐨?u32 琛ㄧず
        let ppub_u32_x = { let mut buf = [0u32; 8]; self.sm9_master.master_public.x.v.to_u32_slice(&mut buf); buf };
        let ppub_u32_y = { let mut buf = [0u32; 8]; self.sm9_master.master_public.y.v.to_u32_slice(&mut buf); buf };

        // GPU 鎵归噺鏍囬噺涔樻硶锛歳路G 鍜?r路Ppub
        let r_g = gpu::batch_sm9_scalar_mul(&r_u32_scalars, &g_u32_x, &g_u32_y);
        let r_ppub = gpu::batch_sm9_scalar_mul(&r_u32_scalars, &ppub_u32_x, &ppub_u32_y);

        // 缁勮瀵嗛挜灏佽缁撴灉
        let mut results = Vec::with_capacity(n);
        for i in 0..n {
            if r_g.result_inf[i] != 0 || r_ppub.result_inf[i] != 0 {
                results.push(crate::crypto::sm9::sm9_wrap(&self.sm9_master.master_public, user_ids[i], key_length));
                continue;
            }

            // R = r路G 鐨勭紪鐮侊紙65 瀛楄妭锛?            let rx = U256::from_u32_slice(&r_g.result_x[i * 8..(i + 1) * 8]);
            let ry = U256::from_u32_slice(&r_g.result_y[i * 8..(i + 1) * 8]);
            let mut encapsulation = Vec::with_capacity(65);
            encapsulation.push(0x04);
            encapsulation.extend_from_slice(&rx.to_bytes_be());
            encapsulation.extend_from_slice(&ry.to_bytes_be());

            // Q = r路Ppub 鐨勫潗鏍?            let qx = U256::from_u32_slice(&r_ppub.result_x[i * 8..(i + 1) * 8]);
            let qy = U256::from_u32_slice(&r_ppub.result_y[i * 8..(i + 1) * 8]);

            // KDF(Q.x || Q.y || ID, key_length)
            let kdf_input = [
                qx.to_bytes_be().to_vec(),
                qy.to_bytes_be().to_vec(),
                user_ids[i].to_vec(),
            ].concat();
            let key = sm9_kdf(&kdf_input, key_length);

            results.push((key, encapsulation));
        }

        results
    }

    /// 鑾峰彇 SM2 鍏挜锛堢敤浜庡閮ㄩ獙璇侊級
    pub fn sm2_public_key(&self) -> &crate::crypto::ec::EcPoint {
        &self.sm2_keypair.public_key
    }

    /// 鑾峰彇 SM9 涓诲叕閽?    pub fn sm9_public_key(&self) -> &crate::crypto::ec::EcPoint {
        &self.sm9_master.master_public
    }

    /// 鏄惁鍚敤瀹屾暣鎬ф牎楠?    pub fn is_integrity_enabled(&self) -> bool {
        self.integrity_enabled
    }

    /// 鏄惁鍚敤绛惧悕
    pub fn is_sign_enabled(&self) -> bool {
        self.sign_enabled
    }

    /// 鍚敤/绂佺敤绛惧悕
    pub fn set_sign_enabled(&mut self, enabled: bool) {
        self.sign_enabled = enabled;
    }
}

/// 鏁版嵁瀹屾暣鎬ц褰曪紙闄勫姞鍦ㄦ瘡琛屾暟鎹悗闈級
#[derive(Debug, Clone)]
pub struct IntegrityRecord {
    /// SM3 鍝堝笇锛?2 瀛楄妭锛?    pub hash: [u8; SM3_HASH_SIZE],
    /// 鍙€?SM2 绛惧悕锛?4 瀛楄妭锛?    pub signature: Option<[u8; SM2_SIG_SIZE]>,
}

impl IntegrityRecord {
    /// 鍒涘缓瀹屾暣鎬ц褰?    pub fn new(hash: [u8; SM3_HASH_SIZE], signature: Option<[u8; SM2_SIG_SIZE]>) -> Self {
        Self { hash, signature }
    }

    /// 搴忓垪鍖栦负瀛楄妭
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(SM3_HASH_SIZE + SM2_SIG_SIZE + 1);
        buf.extend_from_slice(&self.hash);
        if let Some(sig) = &self.signature {
            buf.push(1); // 鏈夌鍚?            buf.extend_from_slice(sig);
        } else {
            buf.push(0); // 鏃犵鍚?        }
        buf
    }

    /// 浠庡瓧鑺傚弽搴忓垪鍖?    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < SM3_HASH_SIZE + 1 {
            return None;
        }
        let hash: [u8; SM3_HASH_SIZE] = data[..SM3_HASH_SIZE].try_into().ok()?;
        let has_sig = data[SM3_HASH_SIZE] != 0;
        let signature = if has_sig {
            if data.len() < SM3_HASH_SIZE + 1 + SM2_SIG_SIZE {
                return None;
            }
            let sig: [u8; SM2_SIG_SIZE] = data[SM3_HASH_SIZE + 1..SM3_HASH_SIZE + 1 + SM2_SIG_SIZE]
                .try_into()
                .ok()?;
            Some(sig)
        } else {
            None
        };
        Some(Self { hash, signature })
    }

    /// 鎬诲瓧鑺傚ぇ灏?    pub fn byte_size(&self) -> usize {
        SM3_HASH_SIZE + 1 + if self.signature.is_some() { SM2_SIG_SIZE } else { 0 }
    }
}

/// SM9 瀵嗛挜娲剧敓鍑芥暟锛堝熀浜?SM3锛屼笌 sm9.rs 涓殑 kdf 閫昏緫涓€鑷达級
fn sm9_kdf(z: &[u8], klen: usize) -> Vec<u8> {
    use crate::crypto::sm3::Sm3Hash;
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

#[cfg(test)]
#[path = "crypto_guard_tests.rs"]
mod crypto_guard_tests;
