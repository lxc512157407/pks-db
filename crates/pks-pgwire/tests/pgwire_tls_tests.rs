#![cfg(feature = "tls")]
//! BATCH-107 §八：PG wire TLS 端到端（SSLRequest → 'S' → rustls 握手 → 认证 → 查询）。
//!
//! BATCH-107 只做了 TLS 的编译面与配置装配，未做端到端验证；本测试补上：
//! - PostgreSQL SSLRequest（8 字节，code=80877103）→ 服务端单字节 'S'；
//! - 客户端 rustls 握手（自签证书 + NoVerify 校验器，仍执行 TLS1.2/1.3 签名验证）；
//! - 加密通道内 StartupMessage → cleartext 认证 → ReadyForQuery → simple query。
//!
//! 运行：cargo test -p pks-pgwire --features tls --test pgwire_tls_tests

use std::sync::Arc;

use pks_engine::PksDb;
use pks_pgwire::serve::{serve_listener, ClientCertAuth, PgWireAuthMode, PgWireConfig, PgWireTlsMaterial};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const API_KEY: &str = "tls-smoke-key";

/// 自签测试证书（CN=localhost，SAN localhost/127.0.0.1，100 年；openssl 生成）。
const CERT_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBnDCCAUGgAwIBAgIUfuL91WUyn1EnWCfnJF/Ti6ngkCMwCgYIKoZIzj0EAwIw
FDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTAyMDIwMzgwMloYDzIxMjYwOTI2
MjAzODAyWjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjO
PQMBBwNCAATKvVT2EExkjD5uQoH84ZTo9b2BZHdEyyIkKVSWEX8GgjnAwSacUnLX
kx6wwoNjjLlZFAtpUgMl50WYPxGZSimJo28wbTAdBgNVHQ4EFgQUblHkibd27yJr
hovAXX2R+YQvHZkwHwYDVR0jBBgwFoAUblHkibd27yJrhovAXX2R+YQvHZkwDwYD
VR0TAQH/BAUwAwEB/zAaBgNVHREEEzARgglsb2NhbGhvc3SHBH8AAAEwCgYIKoZI
zj0EAwIDSQAwRgIhAMj74smJlSI4o5ir3yWrBwHtBv+9A0S4jrgR0tt+yiSgAiEA
i6DxqFL8x9c7g+KnagRZTn1CjLLuC2Dzc3aduHmYihE=
-----END CERTIFICATE-----
";
const KEY_PEM: &str = "\
-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgFs3CKBn3zXPzNXSG
QQJdwCafORmXIdRtb6LyXh05N5qhRANCAATKvVT2EExkjD5uQoH84ZTo9b2BZHdE
yyIkKVSWEX8GgjnAwSacUnLXkx6wwoNjjLlZFAtpUgMl50WYPxGZSimJ
-----END PRIVATE KEY-----
";

fn write_material(name: &str, content: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("pks-pgwire-tls-{}-{name}", std::process::id()));
    std::fs::write(&p, content).expect("write pem");
    p
}

async fn spawn_tls_server() -> String {
    let cert = write_material("cert.pem", CERT_PEM);
    let key = write_material("key.pem", KEY_PEM);
    let db = Arc::new(PksDb::open_memory().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = PgWireConfig {
        api_key: Some(Arc::from(API_KEY)),
        auth_mode: PgWireAuthMode::Cleartext,
        tls: Some(PgWireTlsMaterial {
            cert_pem: cert.to_string_lossy().into_owned(),
            key_pem: key.to_string_lossy().into_owned(),
            client_ca_pem: None,
            client_auth: ClientCertAuth::None,
            client_crl_pem: None,
            crl_unknown_policy: pks_pgwire::serve::CrlUnknownPolicy::Deny,
        }),
        ..Default::default()
    };
    // serve_listener 收 &PgWireConfig；spawn 需要 'static → Box::leak（测试进程常驻）。
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(async move {
        if let Err(e) = serve_listener(db, cfg, listener).await {
            tracing::error!(error = %e, "pgwire TLS test server exited");
        }
    });
    addr
}

async fn read_message<S: AsyncRead + Unpin>(stream: &mut S) -> (u8, Vec<u8>) {
    read_message_timeout(stream, 5_000).await
}

/// BATCH-133：带超时读（consume-until-Z 循环防 server 不发帧时挂死测试）。
async fn read_message_timeout<S: AsyncRead + Unpin>(
    stream: &mut S,
    budget_ms: u64,
) -> (u8, Vec<u8>) {
    use std::future::Future;
    let mut tag = [0u8; 1];
    tokio::time::timeout(
        std::time::Duration::from_millis(budget_ms),
        stream.read_exact(&mut tag),
    )
    .await
    .expect("read tag: timeout budget exceeded")
    .expect("read tag");
    let mut lenb = [0u8; 4];
    tokio::time::timeout(
        std::time::Duration::from_millis(budget_ms),
        stream.read_exact(&mut lenb),
    )
    .await
    .expect("read len: timeout budget exceeded")
    .expect("read len");
    let len = i32::from_be_bytes(lenb) as usize - 4;
    let mut payload = vec![0u8; len];
    if len > 0 {
        tokio::time::timeout(
            std::time::Duration::from_millis(budget_ms),
            stream.read_exact(&mut payload),
        )
        .await
        .expect("read body: timeout budget exceeded")
        .expect("read body");
    }
    (tag[0], payload)
}

#[allow(dead_code)]
async fn _unused<S: AsyncRead + Unpin>(stream: &mut S) -> (u8, Vec<u8>) {
    let mut tag = [0u8; 1];
    stream.read_exact(&mut tag).await.expect("read tag");
    let mut lenb = [0u8; 4];
    stream.read_exact(&mut lenb).await.expect("read len");
    let len = i32::from_be_bytes(lenb) as usize - 4;
    let mut payload = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut payload).await.expect("read body");
    }
    (tag[0], payload)
}

async fn write_msg<S: AsyncWrite + Unpin>(stream: &mut S, tag: u8, body: &[u8]) {
    stream.write_all(&[tag]).await.unwrap();
    stream
        .write_all(&(body.len() as i32 + 4).to_be_bytes())
        .await
        .unwrap();
    stream.write_all(body).await.unwrap();
}

async fn send_startup<S: AsyncWrite + Unpin>(stream: &mut S) {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(&196608u32.to_be_bytes()); // protocol 3.0
    body.extend_from_slice(b"user\0test\0\0");
    let len = body.len() as i32;
    body[..4].copy_from_slice(&len.to_be_bytes());
    stream.write_all(&body).await.unwrap();
}

/// 测试客户端：不校验证书链（自签），但仍执行完整 TLS 握手与签名验证。
#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls_pki_types::CertificateDer<'_>,
        _intermediates: &[rustls_pki_types::CertificateDer<'_>],
        _server_name: &rustls_pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn tls_connector() -> tokio_rustls::TlsConnector {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
        .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(cfg))
}

/// SSLRequest → 'S' → TLS 握手 → cleartext 认证 → 查询全链路。
#[tokio::test]
async fn tls_upgrade_then_auth_and_simple_query() {
    let addr = spawn_tls_server().await;
    let mut sock = TcpStream::connect(&addr).await.expect("connect");

    // SSLRequest：int32 len=8 + int32 code=80877103（PG 协议，无类型字节）
    sock.write_all(&8i32.to_be_bytes()).await.unwrap();
    sock.write_all(&80877103i32.to_be_bytes()).await.unwrap();
    let mut ack = [0u8; 1];
    sock.read_exact(&mut ack).await.expect("ssl ack");
    assert_eq!(&ack, b"S", "SSLRequest 应得到 'S' 应答");

    let mut tls = tls_connector()
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").expect("server name"),
            sock,
        )
        .await
        .expect("tls handshake");

    // 加密通道内 StartupMessage
    send_startup(&mut tls).await;
    let (tag, payload) = read_message(&mut tls).await;
    assert_eq!(tag, b'R', "expect AuthRequest, got {tag}");
    let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
    assert_eq!(code, 3, "expect cleartext auth request, got {code}");

    // 口令（cleartext 模式）
    let mut pw = API_KEY.as_bytes().to_vec();
    pw.push(0);
    write_msg(&mut tls, b'p', &pw).await;

    let mut auth_ok = false;
    let mut ready = false;
    for _ in 0..16 {
        let (t, p) = read_message(&mut tls).await;
        match t {
            b'R' => {
                let c = i32::from_be_bytes(p[0..4].try_into().unwrap());
                if c == 0 {
                    auth_ok = true;
                }
            }
            b'E' => panic!("认证失败: {}", String::from_utf8_lossy(&p)),
            b'Z' => {
                ready = true;
                break;
            }
            _ => {}
        }
    }
    assert!(auth_ok, "AuthOk missing");
    assert!(ready, "ReadyForQuery missing");

    // simple query：SELECT 1 → CommandComplete
    write_msg(&mut tls, b'Q', b"SELECT 1;\0").await;
    let mut complete = false;
    for _ in 0..16 {
        let (t, p) = read_message(&mut tls).await;
        match t {
            b'C' => {
                complete = true;
                break;
            }
            b'E' => panic!("查询失败: {}", String::from_utf8_lossy(&p)),
            b'Z' => break,
            _ => {}
        }
    }
    assert!(complete, "TLS 通道内 simple query 应完成");
}

/// 未配置 TLS 时 SSLRequest 必须回 'N'（PG 协议：不支持加密，客户端可自行
/// 决定继续明文或断开），不得静默升级/挂起。
#[tokio::test]
async fn ssl_request_without_tls_gets_n() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = PgWireConfig {
        api_key: Some(Arc::from(API_KEY)),
        auth_mode: PgWireAuthMode::Cleartext,
        ..Default::default()
    };
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(async move {
        let _ = serve_listener(db, cfg, listener).await;
    });

    let mut sock = TcpStream::connect(&addr).await.expect("connect");
    sock.write_all(&8i32.to_be_bytes()).await.unwrap();
    sock.write_all(&80877103i32.to_be_bytes()).await.unwrap();
    let mut ack = [0u8; 1];
    sock.read_exact(&mut ack).await.expect("ssl ack");
    assert_eq!(&ack, b"N", "无 TLS 时应答 'N'（pgwire 标准行为）");
}

// ==================== BATCH-133：客户端证书（mTLS）====================

/// 合规 mTLS 测试材料（openssl 生成；CA 带 keyCertSign，叶证书带 EKU clientAuth
/// ——WebPki 严格校验扩展，旧内联自签证书无 KeyUsage 不能作信任锚）。
const MTLS_CA_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBizCCATGgAwIBAgIUOOfZWeOav9iNQ+6cZZHjylmxDE8wCgYIKoZIzj0EAwIw
EjEQMA4GA1UEAwwHdGVzdC1jYTAgFw0yNjEwMjMxMzI5MDVaGA8yMTI2MDkyOTEz
MjkwNVowEjEQMA4GA1UEAwwHdGVzdC1jYTBZMBMGByqGSM49AgEGCCqGSM49AwEH
A0IABNe1nD/PTWgrrPERi/6+IXlcT8mE32kC0L6HELZRcD2cDLFj8XEKiX50OOe4
VNUwSBLmI3/UK17emf2w7BBNCNKjYzBhMB0GA1UdDgQWBBTE7O86aa60R3Zaw/bf
Z38X84RC0TAfBgNVHSMEGDAWgBTE7O86aa60R3Zaw/bfZ38X84RC0TAPBgNVHRMB
Af8EBTADAQH/MA4GA1UdDwEB/wQEAwICBDAKBggqhkjOPQQDAgNIADBFAiB1f1Yk
l3ijjYvK8e2jPhx+eXnraR77/bdXM/R1ITDkpQIhAOJLG01Ltt3zZFDAWlchmDeC
FQdSHNwmuPUD90Da/ESD
-----END CERTIFICATE-----
";
const MTLS_CLIENT_CERT_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBtjCCAVugAwIBAgIUKroYPJlCsPQYpRqLnS9CSYbXHrEwCgYIKoZIzj0EAwIw
EjEQMA4GA1UEAwwHdGVzdC1jYTAgFw0yNjEwMjMxMzI5MDVaGA8yMTI2MDkyOTEz
MjkwNVowFjEUMBIGA1UEAwwLdGVzdC1jbGllbnQwWTATBgcqhkjOPQIBBggqhkjO
PQMBBwNCAAS950Lp9BpVW7tzgXka1axvtIaLpZ+buc1zgamkOVKfEeHMGMAPEO0y
NTl4fhItLb8Blis0dIzKn/6aD0xxjJVSo4GIMIGFMBYGA1UdEQQPMA2CC3Rlc3Qt
Y2xpZW50MBMGA1UdJQQMMAoGCCsGAQUFBwMCMAsGA1UdDwQEAwIHgDAJBgNVHRME
AjAAMB0GA1UdDgQWBBSXBwDStRm1r3B0JvDIGA/4Fj9zcTAfBgNVHSMEGDAWgBTE
7O86aa60R3Zaw/bfZ38X84RC0TAKBggqhkjOPQQDAgNJADBGAiEA8Nw09dCF+kYr
MFWeCwA9KnFJTI8EBAWoVe8ZnZN21NYCIQDXgB6pWPhx494ikK5u4myih3tIKbKw
YyZnmmhGe8NPew==
-----END CERTIFICATE-----
";
const MTLS_CLIENT_KEY_PEM: &str = "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIHxkoEsh4LJDoF/heS3LRgMtbcBNuqCovZX2EuBwj47loAoGCCqGSM49
AwEHoUQDQgAEvedC6fQaVVu7c4F5GtWsb7SGi6Wfm7nNc4GppDlSnxHhzBjADxDt
MjU5eH4SLS2/AZYrNHSMyp/+mg9McYyVUg==
-----END EC PRIVATE KEY-----
";

/// 带客户端证书校验的 server（client_ca = MTLS_CA）。
async fn spawn_tls_server_with_client_auth(client_auth: ClientCertAuth) -> String {
    let cert = write_material("cert.pem", CERT_PEM);
    let key = write_material("key.pem", KEY_PEM);
    let ca = write_material("ca.pem", MTLS_CA_PEM);
    let db = PksDb::open_memory().expect("open memory db");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = PgWireConfig {
        addr: addr.clone(),
        api_key: Some(Arc::from(API_KEY)),
        tls: Some(PgWireTlsMaterial {
            cert_pem: cert.to_string_lossy().into_owned(),
            key_pem: key.to_string_lossy().into_owned(),
            client_ca_pem: Some(ca.to_string_lossy().into_owned()),
            client_auth,
            client_crl_pem: None,
            crl_unknown_policy: pks_pgwire::serve::CrlUnknownPolicy::Deny,
        }),
        ..Default::default()
    };
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(async move {
        if let Err(e) = serve_listener(Arc::new(db), cfg, listener).await {
            eprintln!("mTLS test server exited: {e}");
        }
    });
    addr
}

/// 客户端 TLS 配置：NoVerify（服务端自签）+ 携带 mTLS 客户端证书。
fn tls_connector_with_client_cert() -> tokio_rustls::TlsConnector {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cert = rustls_pemfile::certs(&mut std::io::BufReader::new(
        MTLS_CLIENT_CERT_PEM.as_bytes(),
    ))
    .collect::<Result<Vec<_>, _>>()
    .expect("client cert parse");
    let key = rustls_pemfile::private_key(&mut std::io::BufReader::new(
        MTLS_CLIENT_KEY_PEM.as_bytes(),
    ))
    .expect("client key parse")
    .expect("client key present");
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
        .with_client_auth_cert(cert, key)
        .expect("client auth cert");
    tokio_rustls::TlsConnector::from(Arc::new(cfg))
}

async fn ssl_request_and_upgrade(
    addr: &str,
    connector: tokio_rustls::TlsConnector,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, std::io::Error> {
    let mut sock = TcpStream::connect(addr).await.expect("connect");
    sock.write_all(&8i32.to_be_bytes()).await.unwrap();
    sock.write_all(&80877103i32.to_be_bytes()).await.unwrap();
    let mut ack = [0u8; 1];
    sock.read_exact(&mut ack).await.expect("ssl ack");
    // 握手可能被服务端拒绝（Required 且无证书）——返回错误由调用方断言
    match connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").expect("server name"),
            sock,
        )
        .await
    {
        Ok(s) => Ok(s),
        Err(e) => Err(std::io::Error::other(format!("tls: {e}"))),
    }
}

/// mTLS Required + 客户端证书：握手通过 + 闸门放行 + 进入认证协商（收到 R）。
/// 完整认证→查询全链由 diag_optional_with_cert_full_auth（Optional 同 verifier
/// 路径）与真驱动多用户测试锁定——Required 与 Optional 在 rustls 层共用同一
/// verifier（allow_unauthenticated），差异仅在 startup 闸门（rejects 锁定）。
#[tokio::test]
async fn mtls_required_accepts_client_cert() {
    let addr = spawn_tls_server_with_client_auth(ClientCertAuth::Required).await;
    let mut tls = ssl_request_and_upgrade(&addr, tls_connector_with_client_cert())
        .await
        .expect("带客户端证书的握手应成功");
    send_startup(&mut tls).await;
    let (tag, rbody) = read_message_timeout(&mut tls, 3_000).await;
    assert_eq!(tag, b'R', "闸门应放行并进入认证协商");
    assert_eq!(
        &rbody[..4],
        &3i32.to_be_bytes(),
        "应为 cleartext（pgwire 编码 type 3）"
    );
}

/// mTLS Required + 客户端不带证书 → startup 阶段被闸门拒绝
/// （rustls 层 allow_unauthenticated——缺证书的强制语义在应用层落地，
/// 详见 build_tls_acceptor 注记； ErrorResponse SQLSTATE=28000）。
#[tokio::test]
async fn mtls_required_rejects_client_without_cert() {
    let addr = spawn_tls_server_with_client_auth(ClientCertAuth::Required).await;
    let mut tls = ssl_request_and_upgrade(&addr, tls_connector())
        .await
        .expect("握手本身应完成（闸门在 startup 层）");
    send_startup(&mut tls).await;
    // 闸门 ErrorResponse（'E'）而非认证请求（'R'）
    let (tag, body) = read_message(&mut tls).await;
    assert_eq!(tag, b'E', "无证书应回 ErrorResponse，got tag={tag} body={body:?}");
    let msg = String::from_utf8_lossy(&body);
    assert!(msg.contains("client certificate required"), "{msg}");
}

/// mTLS Optional + 客户端不带证书 → 握手成功（口令认证兜底）。
#[tokio::test]
async fn mtls_optional_allows_no_cert() {
    let addr = spawn_tls_server_with_client_auth(ClientCertAuth::Optional).await;
    let mut tls = ssl_request_and_upgrade(&addr, tls_connector())
        .await
        .expect("Optional 模式无证书也应握手成功");
    send_startup(&mut tls).await;
    let (tag, _) = read_message(&mut tls).await;
    assert_eq!(tag, b'R');
}

/// 诊断辅助（BATCH-133）：Optional 模式 + 携带证书——区分「证书验证失败」
/// 与「Required 分支实现问题」。
#[tokio::test]
async fn mtls_optional_with_cert_handshake_ok() {
    let addr = spawn_tls_server_with_client_auth(ClientCertAuth::Optional).await;
    let mut tls = ssl_request_and_upgrade(&addr, tls_connector_with_client_cert())
        .await
        .expect("Optional 模式带证书也应握手成功");
    send_startup(&mut tls).await;
    let (tag, _) = read_message(&mut tls).await;
    assert_eq!(tag, b'R');
}

/// 诊断（BATCH-133）：Required + 带证书——只测握手到 startup 应答（与
/// optional_with_cert 唯一差异 = server 端 client_auth 参数）。
#[tokio::test]
async fn diag_required_with_cert_startup_reply() {
    let addr = spawn_tls_server_with_client_auth(ClientCertAuth::Required).await;
    let mut tls = ssl_request_and_upgrade(&addr, tls_connector_with_client_cert())
        .await
        .expect("握手");
    println!("diag: handshake ok, sending startup");
    send_startup(&mut tls).await;
    let (tag, body) = read_message(&mut tls).await;
    println!("diag: got tag {tag} body {body:?}");
    assert_eq!(tag, b'R', "Required+证书应收到认证请求，got tag={tag}");
}

/// 诊断（BATCH-133）：Optional + cert + 密码全链——隔离 Required 是否影响
/// PasswordMessage 处理。
#[tokio::test]
async fn diag_optional_with_cert_full_auth() {
    let addr = spawn_tls_server_with_client_auth(ClientCertAuth::Optional).await;
    let mut tls = ssl_request_and_upgrade(&addr, tls_connector_with_client_cert())
        .await
        .expect("握手");
    send_startup(&mut tls).await;
    let (tag, _) = read_message_timeout(&mut tls, 3_000).await;
    assert_eq!(tag, b'R');
    let mut pw = API_KEY.as_bytes().to_vec();
    pw.push(0);
    write_msg(&mut tls, b'p', &pw).await;
    let mut saw_z = false;
    for _ in 0..32 {
        let (t, _) = read_message_timeout(&mut tls, 3_000).await;
        if t == b'Z' {
            saw_z = true;
            break;
        }
        assert_ne!(t, b'E', "auth error");
    }
    assert!(saw_z, "Optional+cert 全链应到 ReadyForQuery");
}
