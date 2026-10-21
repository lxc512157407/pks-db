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
use pks_pgwire::serve::{serve_listener, PgWireAuthMode, PgWireConfig, PgWireTlsMaterial};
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
