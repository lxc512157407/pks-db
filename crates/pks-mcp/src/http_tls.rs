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
        return Err("[tls] cert_path 为空（enabled=true 时必填）".into());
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
        return Err("[tls] key_path 为空（enabled=true 时必填）".into());
    }
    let data = std::fs::read(path).map_err(|e| format!("读取私钥失败 {path}: {e}"))?;
    let mut reader = std::io::BufReader::new(&data[..]);
    rustls_pemfile::private_key(&mut reader)
        .map_err(|e| format!("解析私钥 PEM 失败 {path}: {e}"))?
        .ok_or_else(|| format!("私钥 PEM 中未找到 PRIVATE KEY 段: {path}"))
}
