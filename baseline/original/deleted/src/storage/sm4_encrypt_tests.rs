use super::*;

#[test]
fn test_encrypt_decrypt_roundtrip() {
    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);

    let plaintext = b"Hello, SM4-GCM encryption!";
    let encrypted = cipher.encrypt(plaintext);

    // 鍔犲瘑鍚庨暱搴?= plaintext + nonce(12) + tag(16)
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

    // 涓ゆ鍔犲瘑鐨?nonce 涓嶅悓锛屽瘑鏂囦篃涓嶅悓
    assert_ne!(enc1, enc2);

    // 浣嗛兘鑳芥纭В瀵?    assert_eq!(cipher.decrypt(&enc1).unwrap(), plaintext);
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
    // 绡℃敼瀵嗘枃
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

// ========== 浠ヤ笅涓鸿拷鍔犵殑 10 涓柊娴嬭瘯 ==========

#[test]
fn test_cipher_new_initialization() {
    // 楠岃瘉 Sm4Cipher::new 鑳芥纭垵濮嬪寲锛屼笉鍚屽瘑閽ヤ骇鐢熶笉鍚屽姞瀵嗙粨鏋?    let key_a = [0xAAu8; 16];
    let key_b = [0xBBu8; 16];
    let cipher_a = Sm4Cipher::new(&key_a);
    let cipher_b = Sm4Cipher::new(&key_b);

    let plaintext = b"init test";
    let enc_a = cipher_a.encrypt(plaintext);
    let enc_b = cipher_b.encrypt(plaintext);

    // 涓嶅悓瀵嗛挜鍔犲瘑鍚屼竴鏄庢枃锛屽瘑鏂囧繀鐒朵笉鍚岋紙璺宠繃鍓?2瀛楄妭nonce锛屾瘮杈冨瘑鏂囬儴鍒嗭級
    assert_ne!(&enc_a[SM4_NONCE_SIZE..], &enc_b[SM4_NONCE_SIZE..]);

    // 鍚勮嚜瑙ｅ瘑姝ｇ‘
    assert_eq!(cipher_a.decrypt(&enc_a).unwrap(), plaintext);
    assert_eq!(cipher_b.decrypt(&enc_b).unwrap(), plaintext);

    // 浜ゅ弶瑙ｅ瘑澶辫触
    assert!(cipher_a.decrypt(&enc_b).is_none());
    assert!(cipher_b.decrypt(&enc_a).is_none());
}

#[test]
fn test_encrypt_decrypt_various_lengths() {
    let cipher = Sm4Cipher::new(&[0x10u8; 16]);

    // 娴嬭瘯浠?1 瀛楄妭鍒?4096 瀛楄妭鐨勫绉嶉暱搴?    for len in [1, 2, 7, 15, 16, 17, 31, 32, 63, 64, 128, 256, 1024, 4096] {
        let plaintext: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
        let encrypted = cipher.encrypt(&plaintext);
        assert_eq!(
            encrypted.len(),
            len + SM4_OVERHEAD,
            "瀵嗘枃闀垮害涓嶅尮閰嶏紝plaintext len={len}"
        );
        let decrypted = cipher.decrypt(&encrypted).unwrap();
        assert_eq!(decrypted, plaintext, "寰€杩旇В瀵嗗け璐ワ紝plaintext len={len}");
    }
}

#[test]
fn test_encrypt_empty_plaintext_overhead() {
    let cipher = Sm4Cipher::new(&[0x20u8; 16]);

    let encrypted = cipher.encrypt(b"");

    // 绌烘槑鏂囧姞瀵嗗悗闀垮害搴旀伆濂界瓑浜?overhead锛坣once + tag锛?    assert_eq!(encrypted.len(), SM4_OVERHEAD);

    let decrypted = cipher.decrypt(&encrypted).unwrap();
    assert!(decrypted.is_empty());
}

#[test]
fn test_wrong_key_single_bit_flip() {
    let key = [0x33u8; 16];
    let cipher_correct = Sm4Cipher::new(&key);

    let plaintext = b"flip one bit";
    let encrypted = cipher_correct.encrypt(plaintext);

    // 閫愪綅缈昏浆瀵嗛挜涓殑姣忎釜 bit锛岄獙璇佽В瀵嗗叏閮ㄥけ璐?    for byte_idx in 0..16 {
        for bit_idx in 0..8 {
            let mut bad_key = key;
            bad_key[byte_idx] ^= 1 << bit_idx;
            let cipher_bad = Sm4Cipher::new(&bad_key);
            assert!(
                cipher_bad.decrypt(&encrypted).is_none(),
                "缈昏浆 byte[{byte_idx}] bit[{bit_idx}] 鍚庝笉搴旇В瀵嗘垚鍔?
            );
        }
    }
}

#[test]
fn test_corrupted_nonce_fails() {
    let cipher = Sm4Cipher::new(&[0x44u8; 16]);
    let mut encrypted = cipher.encrypt(b"protect nonce");

    // 绡℃敼 nonce 鍖哄煙锛堝墠 12 瀛楄妭锛変腑鐨勪竴涓瓧鑺?    encrypted[0] ^= 0x01;
    assert!(
        cipher.decrypt(&encrypted).is_none(),
        "nonce 琚鏀瑰悗瑙ｅ瘑搴斿け璐?
    );
}

#[test]
fn test_corrupted_tag_fails() {
    let cipher = Sm4Cipher::new(&[0x55u8; 16]);
    let mut encrypted = cipher.encrypt(b"protect tag");

    // 绡℃敼 tag 鍖哄煙锛堟渶鍚?16 瀛楄妭锛変腑鐨勪竴涓瓧鑺?    let tag_start = encrypted.len() - SM4_TAG_SIZE;
    encrypted[tag_start + 5] ^= 0xFF;
    assert!(
        cipher.decrypt(&encrypted).is_none(),
        "tag 琚鏀瑰悗瑙ｅ瘑搴斿け璐?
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

    // 100 娆″姞瀵嗙殑 nonce 搴斿叏閮ㄤ笉鍚?    nonces.sort();
    nonces.dedup();
    assert_eq!(
        nonces.len(),
        count,
        "100 娆″姞瀵嗕腑鍑虹幇閲嶅 nonce"
    );
}

#[test]
fn test_large_block_encrypt_performance() {
    let cipher = Sm4Cipher::new(&[0x77u8; 16]);

    // 1MB 鏁版嵁
    let plaintext = vec![0xABu8; 1024 * 1024];

    let start = std::time::Instant::now();
    let encrypted = cipher.encrypt(&plaintext);
    let encrypt_elapsed = start.elapsed();

    let start = std::time::Instant::now();
    let decrypted = cipher.decrypt(&encrypted).unwrap();
    let decrypt_elapsed = start.elapsed();

    assert_eq!(decrypted, plaintext);
    assert_eq!(encrypted.len(), plaintext.len() + SM4_OVERHEAD);

    // 鎬ц兘鏂█锛?MB 鍔犺В瀵嗗簲鍦?5 绉掑唴瀹屾垚锛堜繚瀹堥槇鍊硷級
    assert!(
        encrypt_elapsed.as_secs() < 5,
        "1MB 鍔犲瘑鑰楁椂杩囬暱: {:?}",
        encrypt_elapsed
    );
    assert!(
        decrypt_elapsed.as_secs() < 5,
        "1MB 瑙ｅ瘑鑰楁椂杩囬暱: {:?}",
        decrypt_elapsed
    );
}

#[test]
fn test_special_characters_and_binary_data() {
    let cipher = Sm4Cipher::new(&[0x88u8; 16]);

    // 鍚?Unicode 涓枃銆乪moji銆佹帶鍒跺瓧绗︺€佸叏闆躲€佸叏 0xFF 鐨勬贩鍚堟暟鎹?    let mut plaintext = Vec::new();
    plaintext.extend_from_slice("浣犲ソ涓栫晫馃實\n\t\r\0".as_bytes());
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

    // 杩炵画鍔犲瘑 count 娆★紝姣忔鏄庢枃涓嶅悓
    let mut encrypted_list: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(count);
    for i in 0..count {
        let plaintext = format!("sequential message #{i} with varying content").into_bytes();
        let encrypted = cipher.encrypt(&plaintext);
        encrypted_list.push((plaintext, encrypted));
    }

    // 鍐嶉€愪釜瑙ｅ瘑楠岃瘉
    for (i, (plaintext, encrypted)) in encrypted_list.iter().enumerate() {
        let decrypted = cipher.decrypt(encrypted).unwrap_or_else(|| {
            panic!("绗?{i} 鏉℃秷鎭В瀵嗗け璐?)
        });
        assert_eq!(&decrypted, plaintext, "绗?{i} 鏉℃秷鎭唴瀹逛笉鍖归厤");
    }
}
