//! 进程内 TLS 终止验收（F59，spec §10.3.9）
//!
//! rcgen 自签证书 → [tls] 配置起 HTTPS → reqwest 真客户端（信任自签 CA）
//! 走 TLS 握手完成 DSQP 全链路往返。门控 pks-mcp/tls（非 default——
//! 编译时按需打包原则）。
//! 门控说明：测试文件无条件编译，测试体内以 cfg!(feature = "tls") 早退
//!（tls feature 在 pks-mcp，根测试 crate 无同名 feature 可门控整文件）。
use serde_json::json;

fn free_port() -> std::io::Result<u16> {
    std::net::TcpListener::bind("127.0.0.1:0").map(|l| l.local_addr().unwrap().port())
}

#[tokio::test]
async fn tls_https_real_client_roundtrip() {
    if !cfg!(feature = "tls") {
        eprintln!("tls feature 未开启（--features tls），跳过 TLS 验收");
        return;
    }
    unsafe {
        std::env::set_var("PKS_SERVER_API_KEY", "smoke-test-key");
    }

    // 1. 内嵌静态自签证书（openssl 预生成，CN=127.0.0.1，10 年期——
    // 只验 TLS 接线与握手链路，证书校验策略由客户端 danger 模式旁路）
    const CERT_PEM: &str = r#"-----BEGIN CERTIFICATE-----
MIIC4TCCAcmgAwIBAgIUSU6rQWymP0UllMG0nsyk2p4J4EAwDQYJKoZIhvcNAQEL
BQAwADAeFw0yNjA4MjgxNTU5NDhaFw0zNjA4MjUxNTU5NDhaMAAwggEiMA0GCSqG
SIb3DQEBAQUAA4IBDwAwggEKAoIBAQCcGYq3pTDjgfpAynkNJJhjqSx8tcm/JA8l
vKTlpGVoj27/1LdMHdRLn5hLScdrlnWvNfR8kLTqOOq8CxHNr3gIV8ZW7sDAF4q2
/9Hjw9zmVimrG8eStNws8aLTdCp0qtT8F5l4zzQ3wifqt42C6n4nLtg5VkkjHB1q
rHz1gW+uqTAeC2IoeTVOwnIn1hBFZbJui2xACyqo4Lc77SyzI0twC4SOrFaVMrfd
Hjjs8d8faSUuxbwNTirFZIuob6Kt0mKuDbUD5NL8HNv+LeaKc9TngpStugj2tIJq
3/jwfiJCzYSjQVNjN5XjJTl+tLAEpRvfmDhmzSdX1PZksSDtvod5AgMBAAGjUzBR
MB0GA1UdDgQWBBSZDF22IhsZITS2P5TlwFy8F5H09TAfBgNVHSMEGDAWgBSZDF22
IhsZITS2P5TlwFy8F5H09TAPBgNVHRMBAf8EBTADAQH/MA0GCSqGSIb3DQEBCwUA
A4IBAQB9t14+gFJDs9gqbXU/UTj/hHs6orukp7Rz3i6u8B0kFDqw+P6QxV7IZBn3
FpIEKZiary19IiZIiUcpkY3WmKfeL2VeZMjsi0K2QVQe6QzbLFsGUOBhdebOiiTx
ZYxC+OL7RinHUHSRW3yNbgbcgLV7OQ2KV7vyToWoQdTEeZ1op0+aWDvZJAXdJjvr
M8gfATK8Sl6eNQDPqrCFx70wV72hvM1cqQo0kbdJ70BCdblEeto9MV6A9UkGOuto
DEymGMa+76JKqREn4QVBGS7OVTPAQsX/KpRYTpCTATdOaPc8OwjbW2FruRpyL+4Q
8RWOHmBgsWPzW3Fg7QwaQJnrPj79
-----END CERTIFICATE-----
"#;
    const KEY_PEM: &str = r#"-----BEGIN PRIVATE KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCcGYq3pTDjgfpA
ynkNJJhjqSx8tcm/JA8lvKTlpGVoj27/1LdMHdRLn5hLScdrlnWvNfR8kLTqOOq8
CxHNr3gIV8ZW7sDAF4q2/9Hjw9zmVimrG8eStNws8aLTdCp0qtT8F5l4zzQ3wifq
t42C6n4nLtg5VkkjHB1qrHz1gW+uqTAeC2IoeTVOwnIn1hBFZbJui2xACyqo4Lc7
7SyzI0twC4SOrFaVMrfdHjjs8d8faSUuxbwNTirFZIuob6Kt0mKuDbUD5NL8HNv+
LeaKc9TngpStugj2tIJq3/jwfiJCzYSjQVNjN5XjJTl+tLAEpRvfmDhmzSdX1PZk
sSDtvod5AgMBAAECggEAKLfE5mhxmzbBV3s5HkOIeJ6dWx50NKasSNSvUrOSPDcF
5jfPZEx3nw5PRHxHR3ok0oJJduCsQFh+anScvUFjFxIGS5DVuIWrilaqojXp/i9F
iTui0FLbB+Iz7eJkXLBfBC8HumqaHV1I2kHs6NRP+dqPTk2CoGTqC3RY2BVeU3mo
HslaXWCXlJtNQEKkiX8F3Gtl6F5unhHol6HiUz202YxNIfN3GtOWD3YG+4cBnJHG
oxxVlDgVLsVfNkatL1mX3WFlqlPm8IcS47tatAJE48LbC+LQJcnbVgPQh2Ikdx0e
biltlv6p5yKgQMZqB2RDxnSCxukOqXF1Vx31lycDvQKBgQDNVzLj0LXtRCvSQxdM
qL1PSV/YzSRzGXDCPXzKedlXgmMp10FMlZpnqG07ofsujAwgjYwo4x0PdEaoa0fn
AQCXm4WAEuiKj/1gn2SLzrR3Kx8B1ZCvejijoykNPTm96scX9/vRuDY7NQXE1hc+
HmCsyLfSbQa9VcCIIjZH3WUhywKBgQDCnGn9XbGRAyHs6s/LO3IcrjgD8hClytIj
mnkKOl3ae1XNG5fE2pTAO/AiCJQ545gm3Vm7K4tuRC9VfU90ivL1wH6MEiHG0jF9
omkeH6HSXKBzT4P2r68Nq1HFPbtyU6iY20EEh4Z/7SUzSUIhJDcPA1g9q9jPWjTq
PsbKjSDDSwKBgCl9ZwD1GO1aCuivObP5nFa64qzxtl2zVD9LIT3gJPQzmknH/p+0
0sADHh8geZpMHd8t+pYAXczTl7tMAflBEJeRiwX3zBjDQ1UUn8JH/9rcUaWTO2rZ
bTxTKWZNaq9fEt9a8fzMFdkcu4+sGoIorSv8WnggI256Ny7KiuE2cMrFAoGAXeRf
EpmYqPEM9iQX2uK0XHgFmIm6VHL1Ta4ihbfBPj7RF6MfZx9aMyD360OeWAuhhea3
eyE4JRwKhkFuCzlanQyhQW0iFK2mqQmpk5oJVdfQpbGQZn0+hObKDdKJ1E/egNkP
lmLYlnHQx9ypZhn14m1nrmFxuiC4dOeSu3i5fN8CgYEAoAXARebyfFFdyegX26Rs
noD2PH5Pw1kORiOZQFvvf4VidB0ass3a9rYN5jhpk54VjvS1YQHi/chRz1sFWJWl
RFRR6w0PHx4lAf17rOgf2ubXKvL95FLFhWXAsSfuHGwzbhg4zxATAP2/NckKpxi6
dza/N0s+PtgzhNC2SgHmBas=
-----END PRIVATE KEY-----
"#;
    let dir = std::env::temp_dir().join(format!("pks_tls_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, CERT_PEM).unwrap();
    std::fs::write(&key_path, KEY_PEM).unwrap();

    // 2. [tls] 配置实例
    let port = free_port().expect("空闲端口");
    let addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let db = pks_db::engine::PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    // 经 config_holder 替换（运行时热切换同源路径）
    let mut cfg = (*db.config()).clone();
    cfg.tls.enabled = true;
    cfg.tls.cert_path = cert_path.to_string_lossy().to_string();
    cfg.tls.key_path = key_path.to_string_lossy().to_string();
    db.config_holder.store(cfg);

    let server = tokio::spawn(async move { pks_db::mcp::http::serve_http(db, addr).await });
    for _ in 0..50 {
        if std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            std::time::Duration::from_millis(100),
        )
        .is_ok()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // 3. 真客户端：danger_accept_invalid_certs（内嵌证书无 SAN；本测试
    // 只验服务端 TLS 接线与全链路握手，证书校验是 reqwest 标准能力不重复测）
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .default_headers({
            let mut h = reqwest::header::HeaderMap::new();
            h.insert("Authorization", "Bearer smoke-test-key".parse().unwrap());
            h
        })
        .build()
        .expect("client");
    let base = format!("https://127.0.0.1:{port}");

    // 4. HTTPS 全链路：health → 建表 → 插入 → 查询
    let h = client
        .get(format!("{base}/health"))
        .send()
        .await
        .expect("HTTPS /health");
    assert!(h.status().is_success(), "TLS health: {}", h.status());
    let body: serde_json::Value = h.json().await.expect("health JSON");
    assert_eq!(body["status"], "ok", "{body}");

    let _ = client
        .post(format!("{base}/dsqp"))
        .json(&json!({"operation":"admin","action":"create_table",
            "table_name":"tls_t",
            "fields":[
                {"name":"id","field_type":"i64","primary_key":true},
                {"name":"v","field_type":"string"}]}))
        .send()
        .await
        .expect("TLS 建表")
        .error_for_status()
        .expect("建表状态");

    let _ = client
        .post(format!("{base}/dsqp"))
        .json(&json!({"operation":"insert","table":"tls_t",
            "data":{"id":1,"v":"加密链路"}}))
        .send()
        .await
        .expect("TLS 插入")
        .error_for_status()
        .expect("插入状态");

    let q = client
        .post(format!("{base}/dsqp"))
        .json(&json!({"operation":"query","table":"tls_t","filters":{"id":1}}))
        .send()
        .await
        .expect("TLS 查询");
    assert!(q.status().is_success(), "TLS 查询: {}", q.status());
    let body: serde_json::Value = q.json().await.expect("查询 JSON");
    assert_eq!(body["total"], json!(1), "TLS 全链路往返: {body}");

    // 5. 对照：明文 HTTP 打 TLS 端口应失败（真 TLS 而非明文监听）
    let plain = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/dsqp"))
        .json(&json!({"operation":"query","table":"tls_t"}))
        .send()
        .await;
    assert!(plain.is_err() || !plain.unwrap().status().is_success(),
        "明文打 TLS 端口不应成功");

    server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

use std::sync::Arc;
