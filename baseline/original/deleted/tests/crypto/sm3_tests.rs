use pks_db::crypto::sm3::{hmac_sm3, Sm3Hash};

/// 杈呭姪锛氬皢瀛楄妭鏁扮粍鏍煎紡鍖栦负鍗佸叚杩涘埗瀛楃涓?fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

#[test]
fn test_sm3_abc() {
    // GB/T 32905-2016 娴嬭瘯鍚戦噺 1
    let digest = Sm3Hash::hash(b"abc");
    assert_eq!(
        hex(&digest),
        "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0"
    );
}

#[test]
fn test_sm3_abcd_x16() {
    // GB/T 32905-2016 娴嬭瘯鍚戦噺 2锛?abcd" repeated 16 times = 64 bytes
    let data: Vec<u8> = b"abcd".iter().copied().cycle().take(64).collect();
    let digest = Sm3Hash::hash(&data);
    assert_eq!(
        hex(&digest),
        "debe9ff92275b8a138604889c18e5a4d6fdb70e5387e5765293dcba39c0c5732"
    );
}

#[test]
fn test_sm3_empty() {
    // 绌烘秷鎭殑 SM3 鍝堝笇锛堝凡鐭ュ€硷級
    let digest = Sm3Hash::hash(b"");
    assert_eq!(
        hex(&digest),
        "1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b"
    );
}

#[test]
fn test_sm3_streaming() {
    // 娴佸紡鏇存柊搴斾笌涓€娆℃€у搱甯岀粨鏋滀竴鑷?    let one_shot = Sm3Hash::hash(b"abc");

    let mut hasher = Sm3Hash::new();
    hasher.update(b"a");
    hasher.update(b"b");
    hasher.update(b"c");
    let stream = hasher.finalize();

    assert_eq!(one_shot, stream);
}

#[test]
fn test_sm3_streaming_cross_block() {
    // 璺ㄥ潡鏇存柊锛氱涓€涓?update 瓒呰繃 64 瀛楄妭
    let long_data: Vec<u8> = b"abcdefghijklmnopqrstuvwxyz0123456789"
        .iter()
        .copied()
        .cycle()
        .take(200)
        .collect();

    let one_shot = Sm3Hash::hash(&long_data);

    let mut hasher = Sm3Hash::new();
    hasher.update(&long_data[..100]);
    hasher.update(&long_data[100..]);
    let stream = hasher.finalize();

    assert_eq!(one_shot, stream);
}

#[test]
fn test_batch_hash() {
    let msgs: Vec<&[u8]> = vec![b"abc", b"def", b"ghi"];
    let batch = Sm3Hash::batch_hash(&msgs);
    assert_eq!(batch.len(), 3);
    for (i, msg) in msgs.iter().enumerate() {
        assert_eq!(batch[i], Sm3Hash::hash(msg));
    }
}

#[test]
fn test_hmac_sm3_basic() {
    // RFC 4231 椋庢牸鍩烘湰娴嬭瘯锛堜娇鐢?SM3 鏇夸唬 HMAC-SHA-256锛?    let key = b"key";
    let data = b"Hello, HMAC-SM3!";
    let mac = hmac_sm3(key, data);

    // 楠岃瘉闈為浂杈撳嚭
    assert_ne!(mac, [0u8; 32]);

    // 楠岃瘉纭畾鎬?    assert_eq!(mac, hmac_sm3(key, data));
}

#[test]
fn test_hmac_sm3_long_key() {
    // key 闀垮害 > BLOCK_SIZE 鏃跺簲鍏堝搱甯?    let key = vec![0x0bu8; 100];
    let data = b"Hi There";
    let mac = hmac_sm3(&key, data);
    assert_ne!(mac, [0u8; 32]);
}

#[test]
fn test_default_trait() {
    let h1 = Sm3Hash::new();
    let h2 = Sm3Hash::default();
    assert_eq!(h1.finalize(), h2.finalize());
}
