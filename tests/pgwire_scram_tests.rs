#![cfg(feature = "pg-wire")]
//! BATCH-107：SCRAM-SHA-256 认证端到端测试（裸协议客户端，零 SCRAM 库依赖）。
//!
//! RFC 5802/7677 全握手：SASLInitialResponse → SASLContinue(server-first) →
//! client-final(proof) → server-final → AuthOk → simple query 往返。
//! sha2 为唯一算法依赖（dev-dependency，sha2/hmac 手写实现 ~60 行，
//! 与 pgwire 的 ring 实现是独立的两份——测试独立于实现，实现错则测试红）。
//!
//! 运行：cargo test --test pgwire_scram_tests --features pg-wire -- --test-threads=1

use std::sync::Arc;

use pks_db::pgwire::serve::{serve_listener, PgWireAuthMode, PgWireConfig};
use pks_db::PksDb;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const API_KEY: &str = "scram-smoke-key";

/// 起 SCRAM 模式服务器（临时端口）。
async fn spawn_server_scram() -> String {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = PgWireConfig {
        api_key: Some(Arc::from(API_KEY)),
        auth_mode: PgWireAuthMode::ScramSha256,
        ..Default::default()
    };
    // serve_listener 收 &PgWireConfig；spawn 需要 'static → Box::leak（测试进程
    // 生命周期内 server 常驻，泄漏无实际影响）
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(async move {
        if let Err(e) = serve_listener(db, cfg, listener).await {
            tracing::error!(error = %e, "pgwire scram test server exited");
        }
    });
    addr
}

/// 最小 SCRAM-SHA-256 计算（RFC 5802）：HMAC/Hi/proof 手写实现。
mod scram_client {
    use sha2::{Digest, Sha256};

    pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
        let mut k = [0u8; 64];
        if key.len() <= 64 {
            k[..key.len()].copy_from_slice(key);
        } else {
            let h = Sha256::digest(key);
            k[..32].copy_from_slice(&h);
        }
        let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
        let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
        let mut inner = Sha256::new();
        inner.update(ipad);
        inner.update(data);
        let ih = inner.finalize();
        let mut outer = Sha256::new();
        outer.update(opad);
        outer.update(ih);
        let mut out = [0u8; 32];
        out.copy_from_slice(&outer.finalize());
        out
    }

    /// Hi(str, salt, i) = PBKDF2-HMAC-SHA256 单块（RFC 5802 §2.2）。
    pub fn hi(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
        let mut salted_input = salt.to_vec();
        salted_input.extend_from_slice(&1u32.to_be_bytes());
        let mut u = hmac_sha256(password, &salted_input);
        let mut out = u;
        for _ in 1..iterations {
            u = hmac_sha256(password, &u);
            for i in 0..32 {
                out[i] ^= u[i];
            }
        }
        out
    }

    /// client-final 消息体（c=biws, r=<nonce>, p=<proof-b64>）。
    pub fn client_final(
        server_first: &str,
        password: &str,
        client_first_bare: &str,
    ) -> String {
        let mut nonce = String::new();
        let mut salt_b64 = String::new();
        let mut iters = 4096u32;
        for part in server_first.split(',') {
            if let Some(v) = part.strip_prefix("r=") {
                nonce = v.to_string();
            } else if let Some(v) = part.strip_prefix("s=") {
                salt_b64 = v.to_string();
            } else if let Some(v) = part.strip_prefix("i=") {
                iters = v.parse().unwrap_or(4096);
            }
        }
        let salt = b64_decode(&salt_b64);
        let salted = hi(password.as_bytes(), &salt, iters);
        let client_key = hmac_sha256(&salted, b"Client Key");
        let stored_key: [u8; 32] = Sha256::digest(client_key).into();
        let auth_message =
            format!("{},{},c=biws,r={}", client_first_bare, server_first, nonce);
        let client_signature = hmac_sha256(&stored_key, auth_message.as_bytes());
        let mut proof = [0u8; 32];
        for i in 0..32 {
            proof[i] = client_key[i] ^ client_signature[i];
        }
        format!("c=biws,r={},p={}", nonce, b64_encode(&proof))
    }

    fn b64_decode(s: &str) -> Vec<u8> {
        const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut vals = Vec::new();
        for b in s.bytes() {
            if b == b'=' {
                break;
            }
            vals.push(TBL.iter().position(|t| *t == b).expect("b64 char") as u8);
        }
        let mut out = Vec::new();
        for chunk in vals.chunks(4) {
            let n = (chunk[0] as u32) << 18
                | (chunk.get(1).copied().unwrap_or(0) as u32) << 12
                | (chunk.get(2).copied().unwrap_or(0) as u32) << 6
                | (chunk.get(3).copied().unwrap_or(0) as u32);
            out.push((n >> 16) as u8);
            if chunk.len() > 2 {
                out.push((n >> 8) as u8);
            }
            if chunk.len() > 3 {
                out.push(n as u8);
            }
        }
        out
    }

    pub fn b64_encode(input: &[u8]) -> String {
        const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in input.chunks(3) {
            let n = (chunk[0] as u32) << 16
                | (chunk.get(1).copied().unwrap_or(0) as u32) << 8
                | (chunk.get(2).copied().unwrap_or(0) as u32);
            out.push(TBL[(n >> 18) as usize & 63] as char);
            out.push(TBL[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                TBL[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TBL[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }
}

async fn read_message(stream: &mut TcpStream) -> (u8, Vec<u8>) {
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

async fn write_msg(stream: &mut TcpStream, tag: u8, body: &[u8]) {
    stream.write_all(&[tag]).await.unwrap();
    stream.write_all(&(body.len() as i32 + 4).to_be_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
}

async fn send_startup(stream: &mut TcpStream) {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(&196608u32.to_be_bytes());
    body.extend_from_slice(b"user\0test\0\0");
    let len = body.len() as i32;
    body[..4].copy_from_slice(&len.to_be_bytes());
    stream.write_all(&body).await.unwrap();
}

async fn send_client_first(stream: &mut TcpStream, client_first_bare: &str) {
    let cfb = format!("n,,{client_first_bare}");
    let mut ir = Vec::new();
    ir.extend_from_slice(b"SCRAM-SHA-256\0");
    ir.extend_from_slice(&(cfb.len() as i32).to_be_bytes());
    ir.extend_from_slice(cfb.as_bytes());
    write_msg(stream, b'p', &ir).await;
}

async fn send_client_final(stream: &mut TcpStream, final_msg: &str) {
    write_msg(stream, b'p', final_msg.as_bytes()).await;
}

/// SCRAM-SHA-256 全握手 + simple query 往返（正确密码）。
#[tokio::test]
async fn scram_handshake_roundtrip() {
    let addr = spawn_server_scram().await;
    let mut stream = TcpStream::connect(&addr).await.expect("connect");
    send_startup(&mut stream).await;

    // AuthenticationSASL(10)：机制表须含 SCRAM-SHA-256
    let (tag, payload) = read_message(&mut stream).await;
    assert_eq!(tag, b'R', "expect AuthRequest, got {tag}");
    let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
    assert_eq!(code, 10, "expect SASL request, got {code}");
    let mech = String::from_utf8_lossy(&payload[4..]);
    assert!(mech.contains("SCRAM-SHA-256"), "mech list: {mech}");

    // client-first（GS2 header n,,）
    let client_first_bare = "n=,r=pkstestnonce";
    send_client_first(&mut stream, client_first_bare).await;

    // AuthenticationSASLContinue(11)：server-first（r=/s=/i=）
    let (tag, payload) = read_message(&mut stream).await;
    assert_eq!(tag, b'R');
    let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
    assert_eq!(code, 11, "expect SASL continue, got {code}");
    let server_first = String::from_utf8_lossy(&payload[4..]).to_string();
    assert!(server_first.starts_with("r="), "server_first: {server_first}");
    assert!(server_first.contains("s="), "salt missing: {server_first}");
    assert!(server_first.contains("i="), "iterations missing: {server_first}");

    // client-final（正确密码派生 proof）
    let final_msg = scram_client::client_final(&server_first, API_KEY, client_first_bare);
    send_client_final(&mut stream, &final_msg).await;

    // server-final(11，含 v=server-signature) → AuthOk(0)
    let (tag, payload) = read_message(&mut stream).await;
    assert_eq!(tag, b'R');
    let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
    assert_eq!(code, 12, "expect SASLFinal, got {code}");
    let server_final = String::from_utf8_lossy(&payload[4..]).to_string();
    assert!(server_final.starts_with("v="), "server final: {server_final}");
    let (tag, payload) = read_message(&mut stream).await;
    assert_eq!(tag, b'R');
    let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
    assert_eq!(code, 0, "expect AuthOk, got {code}");

    // 等待认证后序帧（ParameterStatus*/BackendKeyData）到 ReadyForQuery
    let mut tags = String::new();
    for _ in 0..16 {
        let (t, _) = read_message(&mut stream).await;
        tags.push(t as char);
        tags.push(' ');
        if t == b'Z' { break; }
    }
    assert!(tags.contains('Z'), "ReadyForQuery missing, got: {tags}");

    // 会话可用：simple query SELECT 1 → CommandComplete
    write_msg(&mut stream, b'Q', b"SELECT 1; ").await;
    let mut got_complete = false;
    for _ in 0..16 {
        let (tag, _) = read_message(&mut stream).await;
        if tag == b'C' {
            got_complete = true;
            break;
        }
    }
    assert!(got_complete, "simple query after SCRAM should complete");
}

/// SCRAM 错密码：AuthOk 不可达（ErrorResponse 或非零认证码）。
#[tokio::test]
async fn scram_wrong_password_rejected() {
    let addr = spawn_server_scram().await;
    let mut stream = TcpStream::connect(&addr).await.expect("connect");
    send_startup(&mut stream).await;

    let (tag, _) = read_message(&mut stream).await;
    assert_eq!(tag, b'R');

    let client_first_bare = "n=,r=pkstestnonce";
    send_client_first(&mut stream, client_first_bare).await;

    let (tag, payload) = read_message(&mut stream).await;
    assert_eq!(tag, b'R');
    let server_first = String::from_utf8_lossy(&payload[4..]).to_string();

    let final_msg =
        scram_client::client_final(&server_first, "wrong-password", client_first_bare);
    send_client_final(&mut stream, &final_msg).await;

    let mut saw_error = false;
    for _ in 0..4 {
        let (tag, payload) = read_message(&mut stream).await;
        if tag == b'E' {
            saw_error = true;
            break;
        }
        if tag == b'R' {
            let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
            if code != 11 && code != 0 {
                saw_error = true;
                break;
            }
        }
    }
    assert!(saw_error, "wrong password must be rejected");
}
