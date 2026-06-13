use pks_db::crypto::sm4::Sm4Cipher;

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
