//! SM2 PKCS#8 / SPKI PEM 编解码集成测试（Plan 15 S15.2）
//!
//! 需要 `sm2-pki` feature，CI 通过以下方式运行：
//! ```bash
//! cargo test --features sm2-pki --test sm2_pki_tests
//! ```

#[cfg(feature = "sm2-pki")]
mod sm2_pki {
    use pks_db::crypto::sm2::{
        Sm2KeyPair, export_pkcs8_pem, export_spki_pem, import_pkcs8_pem, import_spki_pem,
    };

    // -----------------------------------------------------------------------
    // PKCS#8 私钥往返测试
    // -----------------------------------------------------------------------

    /// 生成密钥对 → 导出 PKCS#8 PEM → 导入 → 验证私钥和公钥一致
    #[test]
    fn pkcs8_roundtrip_preserves_key_pair() {
        let kp = Sm2KeyPair::generate().expect("生成密钥对失败");

        let pem = export_pkcs8_pem(&kp).expect("导出 PKCS#8 PEM 失败");
        assert!(
            pem.contains("-----BEGIN PRIVATE KEY-----"),
            "PEM 应包含开始标签"
        );
        assert!(
            pem.contains("-----END PRIVATE KEY-----"),
            "PEM 应包含结束标签"
        );

        let imported = import_pkcs8_pem(&pem).expect("导入 PKCS#8 PEM 失败");

        assert_eq!(
            kp.export_private_key(),
            imported.export_private_key(),
            "往返后私钥应一致"
        );
        assert_eq!(
            kp.export_public_key(),
            imported.export_public_key(),
            "往返后公钥应一致"
        );
    }

    /// 多次往返结果稳定（确定性的 DER 编码）
    #[test]
    fn pkcs8_roundtrip_is_deterministic() {
        let kp = Sm2KeyPair::generate().expect("生成密钥对失败");

        let pem1 = export_pkcs8_pem(&kp).expect("首次导出失败");
        let pem2 = export_pkcs8_pem(&kp).expect("二次导出失败");
        assert_eq!(pem1, pem2, "相同密钥的导出结果应确定一致");
    }

    /// 导入→导出→再导入，验证中间 PEM 稳定
    #[test]
    fn pkcs8_reimport_export_cycle() {
        let kp = Sm2KeyPair::generate().expect("生成密钥对失败");
        let pem1 = export_pkcs8_pem(&kp).expect("导出 1 失败");

        let imported = import_pkcs8_pem(&pem1).expect("导入失败");
        let pem2 = export_pkcs8_pem(&imported).expect("导出 2 失败");

        assert_eq!(pem1, pem2, "导入再导出的 PEM 应与原始一致");
    }

    // -----------------------------------------------------------------------
    // SPKI 公钥往返测试
    // -----------------------------------------------------------------------

    /// 生成密钥对 → 导出 SPKI PEM → 导入 → 验证公钥一致（私钥为空）
    #[test]
    fn spki_roundtrip_preserves_public_key() {
        let kp = Sm2KeyPair::generate().expect("生成密钥对失败");

        let pem = export_spki_pem(&kp).expect("导出 SPKI PEM 失败");
        assert!(
            pem.contains("-----BEGIN PUBLIC KEY-----"),
            "PEM 应包含开始标签"
        );
        assert!(
            pem.contains("-----END PUBLIC KEY-----"),
            "PEM 应包含结束标签"
        );

        let imported = import_spki_pem(&pem).expect("导入 SPKI PEM 失败");

        assert_eq!(
            kp.export_public_key(),
            imported.export_public_key(),
            "往返后公钥应一致"
        );
        // SPKI 只含公钥，导入的私钥应为零
        assert_eq!(
            imported.export_private_key(),
            [0u8; 32],
            "SPKI 导入的密钥对应不含私钥"
        );
    }

    /// SPKI 导出确定性
    #[test]
    fn spki_roundtrip_is_deterministic() {
        let kp = Sm2KeyPair::generate().expect("生成密钥对失败");

        let pem1 = export_spki_pem(&kp).expect("首次导出失败");
        let pem2 = export_spki_pem(&kp).expect("二次导出失败");
        assert_eq!(pem1, pem2, "相同密钥的 SPKI 导出结果应确定一致");
    }

    /// PKCS#8 导出 → 用其公钥验证 SPKI 导出 → 公钥应一致
    #[test]
    fn pkcs8_and_spki_share_same_public_key() {
        let kp = Sm2KeyPair::generate().expect("生成密钥对失败");

        let pkcs8_pem = export_pkcs8_pem(&kp).expect("PKCS#8 导出失败");
        let spki_pem = export_spki_pem(&kp).expect("SPKI 导出失败");

        let from_pkcs8 = import_pkcs8_pem(&pkcs8_pem).expect("PKCS#8 导入失败");
        let from_spki = import_spki_pem(&spki_pem).expect("SPKI 导入失败");

        assert_eq!(
            from_pkcs8.export_public_key(),
            from_spki.export_public_key(),
            "PKCS#8 和 SPKI 应共享相同公钥"
        );
    }

    // -----------------------------------------------------------------------
    // 错误路径
    // -----------------------------------------------------------------------

    /// 不正确的 PEM 标签应报错
    #[test]
    fn pkcs8_rejects_wrong_label() {
        let kp = Sm2KeyPair::generate().expect("生成密钥对失败");
        let spki_pem = export_spki_pem(&kp).expect("SPKI 导出失败");

        let result = import_pkcs8_pem(&spki_pem);
        assert!(result.is_err(), "PKCS#8 导入应拒绝 SPKI 标签的 PEM");
    }

    /// SPKI 导入应拒绝 PRIVATE KEY 标签
    #[test]
    fn spki_rejects_wrong_label() {
        let kp = Sm2KeyPair::generate().expect("生成密钥对失败");
        let pkcs8_pem = export_pkcs8_pem(&kp).expect("PKCS#8 导出失败");

        let result = import_spki_pem(&pkcs8_pem);
        assert!(result.is_err(), "SPKI 导入应拒绝 PRIVATE KEY 标签的 PEM");
    }

    /// 乱码数据应解析失败
    #[test]
    fn pkcs8_rejects_garbage() {
        let garbage = "-----BEGIN PRIVATE KEY-----\nZm9vYmFy\n-----END PRIVATE KEY-----";
        let result = import_pkcs8_pem(garbage);
        assert!(result.is_err(), "PKCS#8 应拒绝无效 base64 内容");
    }

    /// 空输入应失败
    #[test]
    fn pkcs8_rejects_empty() {
        let result = import_pkcs8_pem("");
        assert!(result.is_err(), "PKCS#8 应拒绝空输入");
    }

    #[test]
    fn spki_rejects_empty() {
        let result = import_spki_pem("");
        assert!(result.is_err(), "SPKI 应拒绝空输入");
    }
}
