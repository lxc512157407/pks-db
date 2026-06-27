//! openHiTLS KAT 对照测试（Plan 15 S15.3）
//!
//! 验证 PKS-DB 自研 SM4-GCM 与 openHiTLS RFC8998 标准向量一致。
//! SM2/SM3/SM9 向量与现有 KAT 高度重合，作为交叉验证。

#[cfg(test)]
mod sm4_gcm_tests {
    use serde::Deserialize;
    use std::fs;

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Sm4GcmFixture {
        description: String,
        source: String,
        vectors: Vec<Sm4GcmVector>,
    }

    #[derive(Debug, Deserialize)]
    struct Sm4GcmVector {
        id: String,
        key: String,
        iv: String,
        aad: String,
        plaintext: String,
        ciphertext: String,
        tag: String,
    }

    fn load_fixture(path: &str) -> Sm4GcmFixture {
        let content = fs::read_to_string(path).expect("读取 KAT fixture 失败");
        serde_json::from_str(&content).expect("解析 KAT fixture JSON 失败")
    }

    fn h(s: &str) -> Vec<u8> {
        hex::decode(s).expect("hex 解码失败")
    }

    fn h16(s: &str) -> [u8; 16] {
        let v = h(s);
        v.try_into().expect("期望 16 字节")
    }

    // ═══════════════════════════════════════════════════════════════
    // SM4-GCM 加密向量（RFC8998）
    // ═══════════════════════════════════════════════════════════════

    #[test]
    fn sm4_gcm_matches_rfc8998_full_encrypt() {
        let fixture = load_fixture("tests/fixtures/openhi-kat/sm4_gcm_rfc8998.json");

        for v in &fixture.vectors {
            let key = h16(&v.key);
            let iv = h(&v.iv);
            let aad = h(&v.aad);
            let pt = h(&v.plaintext);
            let expected_ct = h(&v.ciphertext);
            let expected_tag = h16(&v.tag);

            let (ct, tag) = pks_db::crypto::sm4::gcm::sm4_gcm_encrypt(&key, &iv, &aad, &pt)
                .unwrap_or_else(|| panic!("{}: 加密返回 None", v.id));

            assert_eq!(
                ct, expected_ct,
                "{}: 密文不匹配",
                v.id,
            );
            assert_eq!(
                tag, expected_tag,
                "{}: 认证标签不匹配",
                v.id,
            );

            // 解密往返
            let decrypted = pks_db::crypto::sm4::gcm::sm4_gcm_decrypt(
                &key, &iv, &aad, &ct, &tag,
            )
            .unwrap_or_else(|| panic!("{}: 解密返回 None", v.id));
            assert_eq!(decrypted, pt, "{}: 解密往返不一致", v.id);
        }
    }

    // ═══════════════════════════════════════════════════════════════
    // 篡改检测：tag/密文被修改应解密失败
    // ═══════════════════════════════════════════════════════════════

    #[test]
    fn sm4_gcm_decrypt_rejects_wrong_tag() {
        let key: [u8; 16] = h16("0123456789ABCDEFFEDCBA9876543210");
        let iv = h("00001234567800000000ABCD");
        let aad = h("FEEDFACEDEADBEEFFEEDFACEDEADBEEFABADDAD2");
        let ct = h("17F399F08C67D5EE19D0DC9969C4BB7D");
        let bad_tag: [u8; 16] = h16("93DE3541E4C2B58177E065A9BF7B62EC");

        let result = pks_db::crypto::sm4::gcm::sm4_gcm_decrypt(&key, &iv, &aad, &ct, &bad_tag);
        assert!(result.is_none(), "篡改 tag 应导致解密失败");
    }

    #[test]
    fn sm4_gcm_decrypt_rejects_wrong_ct() {
        let key: [u8; 16] = h16("0123456789ABCDEFFEDCBA9876543210");
        let iv = h("00001234567800000000ABCD");
        let aad = h("FEEDFACEDEADBEEFFEEDFACEDEADBEEFABADDAD2");
        let bad_ct = h("27F399F08C67D5EE19D0DC9969C4BB7D");
        let tag: [u8; 16] = h16("83DE3541E4C2B58177E065A9BF7B62EC");

        let result = pks_db::crypto::sm4::gcm::sm4_gcm_decrypt(&key, &iv, &aad, &bad_ct, &tag);
        assert!(result.is_none(), "篡改密文应导致解密失败");
    }
}
