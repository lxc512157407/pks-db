use pks_db::storage::sm4_encrypt::{
    Sm4Cipher, SM4_NONCE_SIZE, SM4_OVERHEAD, SM4_TAG_SIZE, clear_encrypted_tag,
    is_encrypted, set_encrypted_tag,
};

#[test]
fn test_encrypt_decrypt_roundtrip() {
    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);

    let plaintext = b"Hello, SM4-GCM encryption!";
    let encrypted = cipher.encrypt(plaintext);

    // 加密后长度 = plaintext + nonce(12) + tag(16)
    assert_eq!(encrypted.len(), plaintext.len() + SM4_OVERHEAD);

    let decrypted = cipher.decrypt(&encrypted).unwrap();
    assert_eq!(decrypted, plaintext);
}

#[test]
fn test_encrypt_empty() {
    let key = [0x01u8; 16];
    let cipher = Sm4Cipher::new(&key);

    let encrypted = cipher.encrypt(b"");
    let decrypted = cipher.decrypt(&encrypted).unwrap();
    assert_eq!(decrypted, b"");
}

#[test]
fn test_encrypt_large_value() {
    let key = [0x03u8; 16];
    let cipher = Sm4Cipher::new(&key);

    let plaintext = vec![0xAB; 65536]; // 64KB
    let encrypted = cipher.encrypt(&plaintext);
    let decrypted = cipher.decrypt(&encrypted).unwrap();
    assert_eq!(decrypted, plaintext);
}

#[test]
fn test_different_nonces() {
    let key = [0x04u8; 16];
    let cipher = Sm4Cipher::new(&key);

    let plaintext = b"same data";
    let enc1 = cipher.encrypt(plaintext);
    let enc2 = cipher.encrypt(plaintext);

    // 两次加密的 nonce 不同，密文也不同
    assert_ne!(enc1, enc2);

    // 但都能正确解密
    assert_eq!(cipher.decrypt(&enc1).unwrap(), plaintext);
    assert_eq!(cipher.decrypt(&enc2).unwrap(), plaintext);
}

#[test]
fn test_wrong_key_fails() {
    let cipher1 = Sm4Cipher::new(&[0x01u8; 16]);
    let cipher2 = Sm4Cipher::new(&[0x02u8; 16]);

    let encrypted = cipher1.encrypt(b"secret");
    assert!(cipher2.decrypt(&encrypted).is_none());
}

#[test]
fn test_corrupted_ciphertext_fails() {
    let cipher = Sm4Cipher::new(&[0x05u8; 16]);
    let mut encrypted = cipher.encrypt(b"data");
    // 篡改密文
    let last = encrypted.len() - 1;
    encrypted[last] ^= 0xFF;
    assert!(cipher.decrypt(&encrypted).is_none());
}

#[test]
fn test_too_short_data_fails() {
    let cipher = Sm4Cipher::new(&[0x06u8; 16]);
    assert!(cipher.decrypt(&[0u8; 10]).is_none());
    assert!(cipher.decrypt(&[]).is_none());
}

#[test]
fn test_tag_bits() {
    assert!(!is_encrypted(0x00));
    assert!(!is_encrypted(0x7F));
    assert!(is_encrypted(0x80));
    assert!(is_encrypted(0xFF));

    assert_eq!(set_encrypted_tag(0x00), 0x80);
    assert_eq!(set_encrypted_tag(0x7F), 0xFF);
    assert_eq!(clear_encrypted_tag(0x80), 0x00);
    assert_eq!(clear_encrypted_tag(0xFF), 0x7F);
}

// ========== 以下为追加的 10 个新测试 ==========

#[test]
fn test_cipher_new_initialization() {
    // 验证 Sm4Cipher::new 能正确初始化，不同密钥产生不同加密结果
    let key_a = [0xAAu8; 16];
    let key_b = [0xBBu8; 16];
    let cipher_a = Sm4Cipher::new(&key_a);
    let cipher_b = Sm4Cipher::new(&key_b);

    let plaintext = b"init test";
    let enc_a = cipher_a.encrypt(plaintext);
    let enc_b = cipher_b.encrypt(plaintext);

    // 不同密钥加密同一明文，密文必然不同（跳过前12字节nonce，比较密文部分）
    assert_ne!(&enc_a[SM4_NONCE_SIZE..], &enc_b[SM4_NONCE_SIZE..]);

    // 各自解密正确
    assert_eq!(cipher_a.decrypt(&enc_a).unwrap(), plaintext);
    assert_eq!(cipher_b.decrypt(&enc_b).unwrap(), plaintext);

    // 交叉解密失败
    assert!(cipher_a.decrypt(&enc_b).is_none());
    assert!(cipher_b.decrypt(&enc_a).is_none());
}

#[test]
fn test_encrypt_decrypt_various_lengths() {
    let cipher = Sm4Cipher::new(&[0x10u8; 16]);

    // 测试从 1 字节到 4096 字节的多种长度
    for len in [1, 2, 7, 15, 16, 17, 31, 32, 63, 64, 128, 256, 1024, 4096] {
        let plaintext: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
        let encrypted = cipher.encrypt(&plaintext);
        assert_eq!(
            encrypted.len(),
            len + SM4_OVERHEAD,
            "密文长度不匹配，plaintext len={len}"
        );
        let decrypted = cipher.decrypt(&encrypted).unwrap();
        assert_eq!(decrypted, plaintext, "往返解密失败，plaintext len={len}");
    }
}

#[test]
fn test_encrypt_empty_plaintext_overhead() {
    let cipher = Sm4Cipher::new(&[0x20u8; 16]);

    let encrypted = cipher.encrypt(b"");

    // 空明文加密后长度应恰好等于 overhead（nonce + tag）
    assert_eq!(encrypted.len(), SM4_OVERHEAD);

    let decrypted = cipher.decrypt(&encrypted).unwrap();
    assert!(decrypted.is_empty());
}

#[test]
fn test_wrong_key_single_bit_flip() {
    let key = [0x33u8; 16];
    let cipher_correct = Sm4Cipher::new(&key);

    let plaintext = b"flip one bit";
    let encrypted = cipher_correct.encrypt(plaintext);

    // 逐位翻转密钥中的每个 bit，验证解密全部失败
    for byte_idx in 0..16 {
        for bit_idx in 0..8 {
            let mut bad_key = key;
            bad_key[byte_idx] ^= 1 << bit_idx;
            let cipher_bad = Sm4Cipher::new(&bad_key);
            assert!(
                cipher_bad.decrypt(&encrypted).is_none(),
                "翻转 byte[{byte_idx}] bit[{bit_idx}] 后不应解密成功"
            );
        }
    }
}

#[test]
fn test_corrupted_nonce_fails() {
    let cipher = Sm4Cipher::new(&[0x44u8; 16]);
    let mut encrypted = cipher.encrypt(b"protect nonce");

    // 篡改 nonce 区域（前 12 字节）中的一个字节
    encrypted[0] ^= 0x01;
    assert!(
        cipher.decrypt(&encrypted).is_none(),
        "nonce 被篡改后解密应失败"
    );
}

#[test]
fn test_corrupted_tag_fails() {
    let cipher = Sm4Cipher::new(&[0x55u8; 16]);
    let mut encrypted = cipher.encrypt(b"protect tag");

    // 篡改 tag 区域（最后 16 字节）中的一个字节
    let tag_start = encrypted.len() - SM4_TAG_SIZE;
    encrypted[tag_start + 5] ^= 0xFF;
    assert!(
        cipher.decrypt(&encrypted).is_none(),
        "tag 被篡改后解密应失败"
    );
}

#[test]
fn test_nonce_uniqueness_across_many_encryptions() {
    let cipher = Sm4Cipher::new(&[0x66u8; 16]);
    let plaintext = b"nonce uniqueness";
    let count = 100;

    let mut nonces: Vec<[u8; SM4_NONCE_SIZE]> = Vec::with_capacity(count);
    for _ in 0..count {
        let encrypted = cipher.encrypt(plaintext);
        let mut nonce = [0u8; SM4_NONCE_SIZE];
        nonce.copy_from_slice(&encrypted[..SM4_NONCE_SIZE]);
        nonces.push(nonce);
    }

    // 100 次加密的 nonce 应全部不同
    nonces.sort();
    nonces.dedup();
    assert_eq!(
        nonces.len(),
        count,
        "100 次加密中出现重复 nonce"
    );
}

#[test]
fn test_large_block_encrypt_performance() {
    let cipher = Sm4Cipher::new(&[0x77u8; 16]);

    // 1MB 数据
    let plaintext = vec![0xABu8; 1024 * 1024];

    let start = std::time::Instant::now();
    let encrypted = cipher.encrypt(&plaintext);
    let encrypt_elapsed = start.elapsed();

    let start = std::time::Instant::now();
    let decrypted = cipher.decrypt(&encrypted).unwrap();
    let decrypt_elapsed = start.elapsed();

    assert_eq!(decrypted, plaintext);
    assert_eq!(encrypted.len(), plaintext.len() + SM4_OVERHEAD);

    // 性能断言：1MB 加解密应在 5 秒内完成（保守阈值）
    assert!(
        encrypt_elapsed.as_secs() < 5,
        "1MB 加密耗时过长: {:?}",
        encrypt_elapsed
    );
    assert!(
        decrypt_elapsed.as_secs() < 5,
        "1MB 解密耗时过长: {:?}",
        decrypt_elapsed
    );
}

#[test]
fn test_special_characters_and_binary_data() {
    let cipher = Sm4Cipher::new(&[0x88u8; 16]);

    // 含 Unicode 中文、emoji、控制字符、全零、全 0xFF 的混合数据
    let mut plaintext = Vec::new();
    plaintext.extend_from_slice("你好世界🌍\n\t\r\0".as_bytes());
    plaintext.extend_from_slice(&[0x00, 0x01, 0x7F, 0x80, 0xFE, 0xFF]);
    plaintext.extend_from_slice(&[0xFF; 32]);
    plaintext.extend_from_slice(&[0x00; 32]);

    let encrypted = cipher.encrypt(&plaintext);
    let decrypted = cipher.decrypt(&encrypted).unwrap();
    assert_eq!(decrypted, plaintext);
}

#[test]
fn test_sequential_encrypt_decrypt_stress() {
    let cipher = Sm4Cipher::new(&[0x99u8; 16]);
    let count = 200;

    // 连续加密 count 次，每次明文不同
    let mut encrypted_list: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(count);
    for i in 0..count {
        let plaintext = format!("sequential message #{i} with varying content").into_bytes();
        let encrypted = cipher.encrypt(&plaintext);
        encrypted_list.push((plaintext, encrypted));
    }

    // 再逐个解密验证
    for (i, (plaintext, encrypted)) in encrypted_list.iter().enumerate() {
        let decrypted = cipher.decrypt(encrypted).unwrap_or_else(|| {
            panic!("第 {i} 条消息解密失败")
        });
        assert_eq!(&decrypted, plaintext, "第 {i} 条消息内容不匹配");
    }
}
