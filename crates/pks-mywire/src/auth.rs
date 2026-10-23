//! `mysql_native_password` 认证握手（一期认证方式）。
//!
//! 算法（MySQL 官方 Secure Password Authentication）：
//! - 服务端发 20 字节随机盐 `salt`；
//! - 客户端回 `reply = SHA1(password) XOR SHA1(salt || SHA1(SHA1(password)))`
//!   （XOR 的是**单次哈希** stage1）；
//! - 服务端校验：`candidate = reply XOR SHA1(salt || stage2)` 后
//!   `SHA1(candidate) == stage2`（stage2 = SHA1(SHA1(password))）。
//!   服务端不反推明文，只验证单射关系。

use sha1::{Digest, Sha1};

/// 生成 20 字节盐。熵源：项目 CSPRNG（`pks_crypto::crypto::rng::fill_random`，
/// 与 pks-auth 口令盐同源）——可预测盐会让同一口令的 scramble 可重放。
/// CSPRNG 不可用时降级时间戳+RandomState hash 链（可用性优先，连接线程不因
/// 盐源故障 panic）；盐内零字节置 1（mysql 协议按 NUL 截断解析 part-2）。
pub fn gen_salt() -> [u8; 20] {
    let mut salt = [0u8; 20];
    if pks_crypto::crypto::rng::fill_random(&mut salt).is_err() {
        fallback_salt(&mut salt);
    }
    for b in salt.iter_mut() {
        if *b == 0 {
            *b = 1;
        }
    }
    salt
}

/// 降级熵源（原实现）：std RandomState（OS 种子）混入 pid/纳秒时钟推进。
fn fallback_salt(salt: &mut [u8; 20]) {
    use std::hash::{BuildHasher, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let state = std::collections::hash_map::RandomState::new();
    let mut x = {
        let mut h = state.build_hasher();
        h.write_u64(nanos);
        h.write_usize(std::process::id() as usize);
        h.finish()
    };
    for (i, b) in salt.iter_mut().enumerate() {
        let mut h = state.build_hasher();
        h.write_u64(x);
        h.write_usize(i);
        x = h.finish();
        *b = (x >> 32) as u8;
    }
}

/// 服务端校验客户端回复。空密码约定：两端均空才通过。
pub fn verify_native_password(salt: &[u8], password: &[u8], client_reply: &[u8]) -> bool {
    if password.is_empty() {
        return client_reply.is_empty();
    }
    let stage2 = sha1_hash(&sha1_hash(password)); // SHA1(SHA1(password))
    let mut concat = salt.to_vec();
    concat.extend_from_slice(&stage2);
    let expected = sha1_hash(&concat); // SHA1(salt || stage2)
    // candidate = reply XOR SHA1(salt || stage2) 应还原 stage1 = SHA1(password)，
    // 单射校验：SHA1(candidate) == stage2（服务端不持有/不反推明文）
    let mut candidate = expected.clone();
    for (c, r) in candidate.iter_mut().zip(client_reply.iter()) {
        *c ^= *r;
    }
    sha1_hash(&candidate) == stage2
}

fn sha1_hash(input: &[u8]) -> Vec<u8> {
    let mut h = Sha1::new();
    h.update(input);
    h.finalize().to_vec()
}

// ─────────────────────────────────────────────────────────────────────────────
// caching_sha2_password：fast path（SCRAM 变换，无 RSA）
// ─────────────────────────────────────────────────────────────────────────────

/// caching_sha2_password 的 fast path 校验。
///
/// 客户端无缓存时的完整 exchange（mysql 官方 caching_sha2_password 协议）：
/// reply = XOR(SHA256(password), SHA256(SHA256(SHA256(password)) || salt))
/// ——服务端持口令（本仓模型=API Key），可同式重算比对。客户端有缓存时
/// 发送的是 `salt` 的一次性 scramble，复用同一校验式（缓存命中的 reply
/// 形态=fast auth proof，官方 doc 的 fast path 同公式）。
///
/// full path（客户端要求加密通道传输明文口令）：**BATCH-127 起支持 TLS 通道
/// 变体**——`serve.rs` 在 fast 校验失败且通道已 TLS 时发 AuthMoreData(0x01 0x02)
/// 请求明文口令，NULL 结尾应答常量时间比对（加密通道内明文 = RSA-OAEP 通道
/// 的等价机密性，官方协议 TLS 下的标准形态）。非 TLS 通道 fail-closed 拒绝
/// （明文口令过明文线 = 降级，不做）；RSA-OAEP 裸通道仍不做（需服务器私钥面）。
pub fn verify_caching_sha2_fast(salt: &[u8], password: &[u8], client_reply: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    if password.is_empty() {
        return client_reply.is_empty();
    }
    let sha256 = |b: &[u8]| -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b);
        h.finalize().into()
    };
    let stage1 = sha256(password); // SHA256(password)
    let stage2 = sha256(&stage1); // SHA256(SHA256(password))
    let mut concat = Vec::with_capacity(64);
    concat.extend_from_slice(&stage2);
    concat.extend_from_slice(salt);
    let mask = sha256(&concat); // SHA256(stage2 || salt)
    let mut expected = stage1;
    for (e, m) in expected.iter_mut().zip(mask.iter()) {
        *e ^= m;
    }
    // 比对（长度不等直接 false）
    client_reply.len() == 32 && client_reply == expected
}

/// caching_sha2_password 客户端缓存命中的 fast-auth proof 校验。
/// proof = SHA256(password) XOR SHA256(SHA256(SHA256(password)) || nonce)
/// 与 [verify_caching_sha2_fast] 同式（nonce=本次连接盐）。
pub fn verify_caching_sha2_scramble(nonce: &[u8], password: &[u8], proof: &[u8]) -> bool {
    verify_caching_sha2_fast(nonce, password, proof)
}

/// 常量时间字节串比较（BATCH-127 full path 明文口令比对用；长度不同立即
/// false——长度本身不构成秘密泄露，内容比较不短路）。
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_password_accepts_correct_reply() {
        // 客户端侧官方公式：reply = SHA1(password) XOR SHA1(salt || SHA1(SHA1(password)))
        let salt = gen_salt();
        let pass = b"hunter2";
        let stage1 = sha1_hash(pass);
        let stage2 = sha1_hash(&stage1);
        let mut concat = salt.to_vec();
        concat.extend_from_slice(&stage2);
        let mut reply = sha1_hash(&concat);
        for (r, s) in reply.iter_mut().zip(stage1.iter()) {
            *r ^= *s;
        }
        assert!(verify_native_password(&salt, pass, &reply));
        assert!(!verify_native_password(&salt, pass, &[0u8; 20]));
    }

    #[test]
    fn native_password_empty() {
        let salt = gen_salt();
        assert!(verify_native_password(&salt, b"", &[]));
        assert!(!verify_native_password(&salt, b"x", &[]));
    }

    #[test]
    fn salt_is_csprng_quality() {
        // 无零字节（mysql NUL 截断约束）+ 连续两次不重复（熵活性）。
        for _ in 0..16 {
            let a = gen_salt();
            assert!(a.iter().all(|&b| b != 0), "盐含零字节: {a:?}");
        }
        let a = gen_salt();
        let b = gen_salt();
        assert_ne!(a, b, "连续两盐相同——熵源失效");
    }

    #[test]
    fn caching_sha2_fast_accepts_correct_proof() {
        // 客户端侧官方公式：proof = SHA256(p) XOR SHA256(SHA256(SHA256(p)) || nonce)
        let nonce = gen_salt();
        let pass = b"hunter2";
        let mut proof = {
            use sha2::{Digest, Sha256};
            let s1: [u8; 32] = Sha256::digest(pass).into();
            let s2: [u8; 32] = Sha256::digest(s1).into();
            let mut concat = Vec::with_capacity(52);
            concat.extend_from_slice(&s2);
            concat.extend_from_slice(&nonce);
            let mask: [u8; 32] = Sha256::digest(&concat).into();
            let mut e = s1;
            for (x, m) in e.iter_mut().zip(mask.iter()) {
                *x ^= m;
            }
            e
        };
        assert!(verify_caching_sha2_fast(&nonce, pass, &proof));
        assert!(verify_caching_sha2_scramble(&nonce, pass, &proof));
        proof[0] ^= 1; // 单比特翻转即拒
        assert!(!verify_caching_sha2_fast(&nonce, pass, &proof));
        assert!(!verify_caching_sha2_fast(&nonce, pass, &[0u8; 20])); // 长度形态拒
    }

    #[test]
    fn caching_sha2_empty_password() {
        let nonce = gen_salt();
        assert!(verify_caching_sha2_fast(&nonce, b"", &[]));
        assert!(!verify_caching_sha2_fast(&nonce, b"x", &[]));
    }
}
