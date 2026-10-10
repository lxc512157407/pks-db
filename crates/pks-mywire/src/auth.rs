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
}
