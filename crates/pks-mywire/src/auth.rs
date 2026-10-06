//! `mysql_native_password` 认证握手（一期认证方式）。
//!
//! 算法（MySQL 官方，Secure Password Authentication）：
//! - 服务端发 20 字节随机盐 `salt`；
//! - 客户端回 `reply = SHA1(SHA1(password)) XOR SHA1(salt || SHA1(SHA1(password)))`；
//! - 服务端校验：`reply XOR SHA1(salt || SHA1(SHA1(password))) == SHA1(SHA1(password))`。

use sha1::{Digest, Sha1};

/// 生成 20 字节盐（一期简化熵源；生产换本仓 crypto-gm 安全随机，避免可预测盐）。
pub fn gen_salt() -> [u8; 20] {
    let mut salt = [0u8; 20];
    for (i, b) in salt.iter_mut().enumerate() {
        *b = (i.wrapping_mul(31).wrapping_add(7) as u8) ^ 0xA5;
    }
    salt
}

/// 服务端校验客户端回复。空密码约定：两端均空才通过。
pub fn verify_native_password(salt: &[u8], password: &[u8], client_reply: &[u8]) -> bool {
    if password.is_empty() {
        return client_reply.is_empty();
    }
    let stage2 = sha1_hash(&sha1_hash(password)); // SHA1(SHA1(password))
    let mut concat = salt.to_vec();
    concat.extend_from_slice(&stage2);
    let mut expected = sha1_hash(&concat); // SHA1(salt || stage2)
    for (e, c) in expected.iter_mut().zip(client_reply.iter()) {
        *e ^= *c;
    }
    expected == stage2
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
        let salt = gen_salt();
        let pass = b"hunter2";
        let stage2 = sha1_hash(&sha1_hash(pass));
        let mut concat = salt.to_vec();
        concat.extend_from_slice(&stage2);
        let mut reply = sha1_hash(&concat);
        for (r, s) in reply.iter_mut().zip(stage2.iter()) {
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
}
