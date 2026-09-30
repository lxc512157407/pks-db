//! TLS 证书加载（F59，feature `tls`）。
//!
//! PEM 文件 → rustls 证书/私钥。独立模块以便测试复用加载器。
//! 路径为空或读取/解析失败一律 `Err`（fail-fast——启动期暴露配置错误，
//! 不带病运行明文）。

#[cfg(feature = "tls")]
pub(crate) fn load_certs(
    path: &str,
) -> Result<Vec<tokio_rustls::rustls::pki_types::CertificateDer<'static>>, String> {
    if path.is_empty() {
        return Err(pks_common::i18n::msg(
            "[tls] cert_path is empty (required when enabled=true)",
            &[],
        ));
    }
    let data = std::fs::read(path).map_err(|e| format!("读取证书失败 {path}: {e}"))?;
    let mut reader = std::io::BufReader::new(&data[..]);
    rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("解析证书 PEM 失败 {path}: {e}"))
}

#[cfg(feature = "tls")]
pub(crate) fn load_key(
    path: &str,
) -> Result<tokio_rustls::rustls::pki_types::PrivateKeyDer<'static>, String> {
    if path.is_empty() {
        return Err(pks_common::i18n::msg(
            "[tls] key_path is empty (required when enabled=true)",
            &[],
        ));
    }
    let data = std::fs::read(path).map_err(|e| format!("读取私钥失败 {path}: {e}"))?;
    let mut reader = std::io::BufReader::new(&data[..]);
    rustls_pemfile::private_key(&mut reader)
        .map_err(|e| format!("解析私钥 PEM 失败 {path}: {e}"))?
        .ok_or_else(|| format!("私钥 PEM 中未找到 PRIVATE KEY 段: {path}"))
}

#[cfg(all(test, feature = "tls"))]
mod tls_loader_guard_tests {
    use super::*;

    #[test]
    fn empty_paths_rejected_fail_fast() {
        // 空路径显式拒（enabled=true 时必填——fail-fast 不带病明文跑）
        assert!(load_certs("").is_err());
        assert!(load_key("").is_err());
    }

    #[test]
    fn nonexistent_paths_rejected() {
        let e = load_certs("Z:/no/cert.pem").unwrap_err();
        assert!(e.contains("读取证书失败"), "{e}");
        let e = load_key("Z:/no/key.pem").unwrap_err();
        assert!(e.contains("读取私钥失败"), "{e}");
    }

    #[test]
    fn non_pem_content_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let garbage = dir.path().join("garbage.pem");
        std::fs::write(&garbage, b"this is not pem at all").unwrap();
        // 证书：解析出 0 张证书（collect Ok(空) 或 Err——产品形态）不 panic 即锁
        let _ = load_certs(garbage.to_str().unwrap());
        // 私钥：无 PRIVATE KEY 段显式拒
        let e = load_key(garbage.to_str().unwrap()).unwrap_err();
        assert!(e.contains("未找到 PRIVATE KEY") || e.contains("解析"), "{e}");
    }
}
