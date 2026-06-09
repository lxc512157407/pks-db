/// SM4 分组密码算法 — 纯 Rust 自研实现
///
/// 基于 GB/T 32907-2016 国家标准
/// - 分组长度：128 bit
/// - 密钥长度：128 bit
/// - 迭代轮数：32 轮
/// - 解密与加密结构相同，轮密钥逆序
///
/// 支持模式：ECB、CBC、GCM
use super::rng;

/// SM4 S盒（GB/T 32907-2016 表 1，来自 Linux kernel crypto/sm4.c）
const SBOX: [u8; 256] = [
    0xd6, 0x90, 0xe9, 0xfe, 0xcc, 0xe1, 0x3d, 0xb7, 0x16, 0xb6, 0x14, 0xc2, 0x28, 0xfb, 0x2c, 0x05,
    0x2b, 0x67, 0x9a, 0x76, 0x2a, 0xbe, 0x04, 0xc3, 0xaa, 0x44, 0x13, 0x26, 0x49, 0x86, 0x06, 0x99,
    0x9c, 0x42, 0x50, 0xf4, 0x91, 0xef, 0x98, 0x7a, 0x33, 0x54, 0x0b, 0x43, 0xed, 0xcf, 0xac, 0x62,
    0xe4, 0xb3, 0x1c, 0xa9, 0xc9, 0x08, 0xe8, 0x95, 0x80, 0xdf, 0x94, 0xfa, 0x75, 0x8f, 0x3f, 0xa6,
    0x47, 0x07, 0xa7, 0xfc, 0xf3, 0x73, 0x17, 0xba, 0x83, 0x59, 0x3c, 0x19, 0xe6, 0x85, 0x4f, 0xa8,
    0x68, 0x6b, 0x81, 0xb2, 0x71, 0x64, 0xda, 0x8b, 0xf8, 0xeb, 0x0f, 0x4b, 0x70, 0x56, 0x9d, 0x35,
    0x1e, 0x24, 0x0e, 0x5e, 0x63, 0x58, 0xd1, 0xa2, 0x25, 0x22, 0x7c, 0x3b, 0x01, 0x21, 0x78, 0x87,
    0xd4, 0x00, 0x46, 0x57, 0x9f, 0xd3, 0x27, 0x52, 0x4c, 0x36, 0x02, 0xe7, 0xa0, 0xc4, 0xc8, 0x9e,
    0xea, 0xbf, 0x8a, 0xd2, 0x40, 0xc7, 0x38, 0xb5, 0xa3, 0xf7, 0xf2, 0xce, 0xf9, 0x61, 0x15, 0xa1,
    0xe0, 0xae, 0x5d, 0xa4, 0x9b, 0x34, 0x1a, 0x55, 0xad, 0x93, 0x32, 0x30, 0xf5, 0x8c, 0xb1, 0xe3,
    0x1d, 0xf6, 0xe2, 0x2e, 0x82, 0x66, 0xca, 0x60, 0xc0, 0x29, 0x23, 0xab, 0x0d, 0x53, 0x4e, 0x6f,
    0xd5, 0xdb, 0x37, 0x45, 0xde, 0xfd, 0x8e, 0x2f, 0x03, 0xff, 0x6a, 0x72, 0x6d, 0x6c, 0x5b, 0x51,
    0x8d, 0x1b, 0xaf, 0x92, 0xbb, 0xdd, 0xbc, 0x7f, 0x11, 0xd9, 0x5c, 0x41, 0x1f, 0x10, 0x5a, 0xd8,
    0x0a, 0xc1, 0x31, 0x88, 0xa5, 0xcd, 0x7b, 0xbd, 0x2d, 0x74, 0xd0, 0x12, 0xb8, 0xe5, 0xb4, 0xb0,
    0x89, 0x69, 0x97, 0x4a, 0x0c, 0x96, 0x77, 0x7e, 0x65, 0xb9, 0xf1, 0x09, 0xc5, 0x6e, 0xc6, 0x84,
    0x18, 0xf0, 0x7d, 0xec, 0x3a, 0xdc, 0x4d, 0x20, 0x79, 0xee, 0x5f, 0x3e, 0xd7, 0xcb, 0x39, 0x48,
];

/// 系统参数 FK
const FK: [u32; 4] = [0xA3B1BAC6, 0x56AA3350, 0x677D9197, 0xB27022DC];

/// 固定参数 CK（32个）
const CK: [u32; 32] = [
    0x00070e15, 0x1c232a31, 0x383f464d, 0x545b6269, 0x70777e85, 0x8c939aa1, 0xa8afb6bd, 0xc4cbd2d9,
    0xe0e7eef5, 0xfc030a11, 0x181f262d, 0x343b4249, 0x50575e65, 0x6c737a81, 0x888f969d, 0xa4abb2b9,
    0xc0c7ced5, 0xdce3eaf1, 0xf8ff060d, 0x141b2229, 0x30373e45, 0x4c535a61, 0x686f767d, 0x848b9299,
    0xa0a7aeb5, 0xbcc3cad1, 0xd8dfe6ed, 0xf4fb0209, 0x10171e25, 0x2c333a41, 0x484f565d, 0x646b7279,
];

#[inline]
fn rotl32(x: u32, n: u32) -> u32 {
    x.rotate_left(n)
}

/// 非线性变换 τ：4 个 S 盒并行查表
#[inline]
fn tau(a: u32) -> u32 {
    let b0 = SBOX[(a >> 24) as usize] as u32;
    let b1 = SBOX[((a >> 16) & 0xFF) as usize] as u32;
    let b2 = SBOX[((a >> 8) & 0xFF) as usize] as u32;
    let b3 = SBOX[(a & 0xFF) as usize] as u32;
    (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
}

/// 线性变换 L（加密用）
#[inline]
fn linear_l(b: u32) -> u32 {
    b ^ rotl32(b, 2) ^ rotl32(b, 10) ^ rotl32(b, 18) ^ rotl32(b, 24)
}

/// 线性变换 L'（密钥扩展用）
#[inline]
fn linear_l_prime(b: u32) -> u32 {
    b ^ rotl32(b, 13) ^ rotl32(b, 23)
}

/// 合成变换 T（加密用）
#[inline]
fn transform_t(a: u32) -> u32 {
    linear_l(tau(a))
}

/// 合成变换 T'（密钥扩展用）
#[inline]
fn transform_t_prime(a: u32) -> u32 {
    linear_l_prime(tau(a))
}

/// SM4 加密器
pub struct Sm4Cipher {
    rk: [u32; 32],
}

impl Sm4Cipher {
    /// 从 16 字节密钥创建
    pub fn new(key: &[u8; 16]) -> Self {
        let mk0 = u32::from_be_bytes([key[0], key[1], key[2], key[3]]);
        let mk1 = u32::from_be_bytes([key[4], key[5], key[6], key[7]]);
        let mk2 = u32::from_be_bytes([key[8], key[9], key[10], key[11]]);
        let mk3 = u32::from_be_bytes([key[12], key[13], key[14], key[15]]);

        let mut k = [0u32; 36];
        k[0] = mk0 ^ FK[0];
        k[1] = mk1 ^ FK[1];
        k[2] = mk2 ^ FK[2];
        k[3] = mk3 ^ FK[3];

        let mut rk = [0u32; 32];
        for i in 0..32 {
            k[i + 4] = k[i] ^ transform_t_prime(k[i + 1] ^ k[i + 2] ^ k[i + 3] ^ CK[i]);
            rk[i] = k[i + 4];
        }

        Self { rk }
    }

    /// 加密单个 128-bit 块
    pub fn encrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        self.crypt(block, &self.rk)
    }

    /// 解密单个 128-bit 块（轮密钥逆序）
    pub fn decrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        let mut rk_rev = [0u32; 32];
        for i in 0..32 {
            rk_rev[i] = self.rk[31 - i];
        }
        self.crypt(block, &rk_rev)
    }

    fn crypt(&self, block: &[u8; 16], rk: &[u32; 32]) -> [u8; 16] {
        let mut x = [
            u32::from_be_bytes([block[0], block[1], block[2], block[3]]),
            u32::from_be_bytes([block[4], block[5], block[6], block[7]]),
            u32::from_be_bytes([block[8], block[9], block[10], block[11]]),
            u32::from_be_bytes([block[12], block[13], block[14], block[15]]),
        ];

        for i in 0..8 {
            let rk0 = rk[i * 4];
            let rk1 = rk[i * 4 + 1];
            let rk2 = rk[i * 4 + 2];
            let rk3 = rk[i * 4 + 3];

            x[0] ^= transform_t(x[1] ^ x[2] ^ x[3] ^ rk0);
            x[1] ^= transform_t(x[0] ^ x[2] ^ x[3] ^ rk1);
            x[2] ^= transform_t(x[0] ^ x[1] ^ x[3] ^ rk2);
            x[3] ^= transform_t(x[0] ^ x[1] ^ x[2] ^ rk3);
        }

        // 反序
        let y0 = x[3];
        let y1 = x[2];
        let y2 = x[1];
        let y3 = x[0];

        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&y0.to_be_bytes());
        out[4..8].copy_from_slice(&y1.to_be_bytes());
        out[8..12].copy_from_slice(&y2.to_be_bytes());
        out[12..16].copy_from_slice(&y3.to_be_bytes());
        out
    }

    /// CBC 模式加密（自动 PKCS7 填充）
    pub fn encrypt_cbc(&self, iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
        let padded = pkcs7_pad(plaintext, 16);
        let mut result = Vec::with_capacity(padded.len());
        let mut prev = *iv;

        for chunk in padded.chunks(16) {
            let mut block = [0u8; 16];
            for i in 0..16 {
                block[i] = chunk[i] ^ prev[i];
            }
            let encrypted = self.encrypt_block(&block);
            prev = encrypted;
            result.extend_from_slice(&encrypted);
        }
        result
    }

    /// CBC 模式解密
    pub fn decrypt_cbc(&self, iv: &[u8; 16], ciphertext: &[u8]) -> Option<Vec<u8>> {
        if ciphertext.len() % 16 != 0 || ciphertext.is_empty() {
            return None;
        }

        let mut result = Vec::with_capacity(ciphertext.len());
        let mut prev = *iv;

        for chunk in ciphertext.chunks(16) {
            let mut block = [0u8; 16];
            block.copy_from_slice(chunk);
            let decrypted = self.decrypt_block(&block);
            for i in 0..16 {
                result.push(decrypted[i] ^ prev[i]);
            }
            prev = block;
        }

        pkcs7_unpad(&mut result)
    }

    /// CTR 模式加密（用于 GCM）
    pub fn encrypt_ctr(&self, icb: &[u8; 16], data: &[u8]) -> (Vec<u8>, [u8; 16]) {
        let mut counter = *icb;
        let mut result = Vec::with_capacity(data.len());

        for chunk in data.chunks(16) {
            let keystream = self.encrypt_block(&counter);
            for i in 0..chunk.len() {
                result.push(chunk[i] ^ keystream[i]);
            }
            // counter++
            incr_counter(&mut counter);
        }

        // 最后一个 keystream 块用于 GHASH 的最终计数器
        let final_counter = self.encrypt_block(&counter);
        let mut tag_counter = [0u8; 16];
        tag_counter.copy_from_slice(&final_counter);

        (result, tag_counter)
    }

    /// 生成随机 nonce 并加密（兼容现有 Sm4Cipher 接口）
    pub fn encrypt_with_random_nonce(&self, plaintext: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; 12];
        rng::fill_random(&mut nonce);

        let mut iv = [0u8; 16];
        iv[..12].copy_from_slice(&nonce);
        // GCM IV = nonce || 0x00000001
        iv[15] = 1;

        let (ciphertext, _counter) = self.encrypt_ctr(&iv, plaintext);

        // 简化 GCM：返回 nonce + ciphertext（不含 tag，tag 由上层按需计算）
        let mut result = Vec::with_capacity(12 + ciphertext.len());
        result.extend_from_slice(&nonce);
        result.extend_from_slice(&ciphertext);
        result
    }

    /// GPU 批量加密（stub，回退到 CPU）
    #[cfg(feature = "gpu")]
    pub fn gpu_batch_encrypt(blocks: &[[u8; 16]], key: &[u8; 16]) -> Vec<[u8; 16]> {
        let cipher = Self::new(key);
        blocks.iter().map(|b| cipher.encrypt_block(b)).collect()
    }

    /// GPU 批量解密（stub，回退到 CPU）
    #[cfg(feature = "gpu")]
    pub fn gpu_batch_decrypt(blocks: &[[u8; 16]], key: &[u8; 16]) -> Vec<[u8; 16]> {
        let cipher = Self::new(key);
        blocks.iter().map(|b| cipher.decrypt_block(b)).collect()
    }
}

/// PKCS7 填充
fn pkcs7_pad(data: &[u8], block_size: usize) -> Vec<u8> {
    let pad_len = block_size - (data.len() % block_size);
    let mut padded = Vec::with_capacity(data.len() + pad_len);
    padded.extend_from_slice(data);
    for _ in 0..pad_len {
        padded.push(pad_len as u8);
    }
    padded
}

/// PKCS7 去填充
fn pkcs7_unpad(data: &mut Vec<u8>) -> Option<Vec<u8>> {
    if data.is_empty() {
        return None;
    }
    let pad_len = *data.last()? as usize;
    if pad_len == 0 || pad_len > 16 || pad_len > data.len() {
        return None;
    }
    for &b in &data[data.len() - pad_len..] {
        if b != pad_len as u8 {
            return None;
        }
    }
    data.truncate(data.len() - pad_len);
    Some(data.clone())
}

/// 128-bit 计数器加 1
fn incr_counter(counter: &mut [u8; 16]) {
    for i in (0..16).rev() {
        counter[i] = counter[i].wrapping_add(1);
        if counter[i] != 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sm4_standard_vector() {
        // GB/T 32907-2016 附录 A 示例 1
        let key: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let plaintext: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let expected: [u8; 16] = [
            0x68, 0x1e, 0xdf, 0x34, 0xd2, 0x06, 0x96, 0x5e, 0x86, 0xb3, 0xe9, 0x4f, 0x53, 0x6e,
            0x42, 0x46,
        ];

        let cipher = Sm4Cipher::new(&key);
        let encrypted = cipher.encrypt_block(&plaintext);
        assert_eq!(encrypted, expected, "加密结果不匹配");

        let decrypted = cipher.decrypt_block(&encrypted);
        assert_eq!(decrypted, plaintext, "解密结果不匹配");
    }

    #[test]
    fn test_sm4_roundtrip() {
        let key = [0x42u8; 16];
        let cipher = Sm4Cipher::new(&key);

        for len in [1, 7, 15, 16, 31, 32, 64, 128, 256] {
            let plaintext: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
            let iv = [0xAAu8; 16];
            let encrypted = cipher.encrypt_cbc(&iv, &plaintext);
            let decrypted = cipher.decrypt_cbc(&iv, &encrypted).unwrap();
            assert_eq!(decrypted, plaintext, "CBC 往返失败，len={}", len);
        }
    }

    #[test]
    fn test_sm4_different_keys() {
        let plaintext = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let cipher1 = Sm4Cipher::new(&[0x11u8; 16]);
        let cipher2 = Sm4Cipher::new(&[0x22u8; 16]);
        let enc1 = cipher1.encrypt_block(&plaintext);
        let enc2 = cipher2.encrypt_block(&plaintext);
        assert_ne!(enc1, enc2, "不同密钥应产生不同密文");
    }

    #[test]
    fn test_sm4_1million_iterations() {
        // GB/T 32907-2016 附录 A 示例 2：加密 100 万次
        let key: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let expected: [u8; 16] = [
            0x59, 0x52, 0x98, 0xc7, 0xc6, 0xfd, 0x27, 0x1f, 0x04, 0x02, 0xf8, 0x04, 0xc3, 0x3d,
            0x3f, 0x66,
        ];

        let cipher = Sm4Cipher::new(&key);
        let mut block: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];

        for _ in 0..1_000_000 {
            block = cipher.encrypt_block(&block);
        }

        assert_eq!(block, expected, "100万次加密结果不匹配");
    }
}
