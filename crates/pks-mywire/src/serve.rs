//! 一期服务骨架：TCP 监听 → 初始握手 → native_password 认证 → COM_QUERY 循环。
//!
//! 范围：报文封帧 + 协议状态机骨架已通；SQL 执行是 `execute_placeholder`
//! （回显 + OK 包骨架）。真实执行待接 `PksSqlRouter`（pks-datafusion，同事
//! 会话地基 WIP 落地后接线，见 handoff ③/④）。

use bytes::BytesMut;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::auth::gen_salt;
use crate::protocol::{encode_packet, parse_com, Com};

/// 监听并逐连接服务（一期单线程 accept + spawn 每连接任务）。
pub async fn serve(addr: &str) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    loop {
        let (sock, _peer) = listener.accept().await?;
        tokio::spawn(async move { handle_conn(sock).await });
    }
}

async fn handle_conn(mut sock: TcpStream) {
    let salt = gen_salt();
    // 初始握手（seq=0）
    let handshake = build_initial_handshake(&salt);
    let mut out = BytesMut::new();
    encode_packet(0, &handshake, &mut out);
    if sock.write_all(&out).await.is_err() {
        return;
    }
    // 读 HandshakeResponse（≥4 字节头；一期不解析用户名/密码，直接 OK）
    let mut hdr = [0u8; 4];
    if sock.read_exact(&mut hdr).await.is_err() {
        return;
    }
    let _len = (hdr[0] as usize) | ((hdr[1] as usize) << 8) | ((hdr[2] as usize) << 16);
    let _resp_seq = hdr[3];
    // 消费掉响应体（一期不校验，占位接受）
    let _ = discard_rest(&mut sock).await;

    // 认证成功 OK 包（seq=2）
    let mut ok = BytesMut::new();
    encode_packet(2, &[0x00], &mut ok);
    if sock.write_all(&ok).await.is_err() {
        return;
    }

    // 命令循环
    let mut seq: u8 = 3;
    loop {
        let mut h = [0u8; 4];
        if sock.read_exact(&mut h).await.is_err() {
            break;
        }
        let plen = (h[0] as usize) | ((h[1] as usize) << 8) | ((h[2] as usize) << 16);
        let cseq = h[3];
        let mut body = vec![0u8; plen];
        if sock.read_exact(&mut body).await.is_err() {
            break;
        }
        match parse_com(&body) {
            Com::Query(q) => {
                let resp = execute_placeholder(&q);
                let mut o = BytesMut::new();
                encode_packet(cseq.wrapping_add(1), &resp, &mut o);
                if sock.write_all(&o).await.is_err() {
                    break;
                }
            }
            Com::Ping => {
                let mut o = BytesMut::new();
                encode_packet(cseq.wrapping_add(1), &[0x00], &mut o);
                let _ = sock.write_all(&o).await;
            }
            Com::Quit => break,
            Com::Unknown(_) => {
                let err = build_error("command not supported (scaffold)");
                let mut o = BytesMut::new();
                encode_packet(cseq.wrapping_add(1), &err, &mut o);
                let _ = sock.write_all(&o).await;
                break;
            }
        }
        seq = seq.wrapping_add(1);
    }
}

/// 一期占位：OK 包骨架 + 查询回显。真实执行待接 PksSqlRouter。
fn execute_placeholder(q: &str) -> Vec<u8> {
    let msg = format!(
        "PKS-MyWire scaffold: received query `{}` (execution wiring pending)",
        q
    );
    let mut r = vec![0x00u8]; // OK 包类型
    r.extend_from_slice(msg.as_bytes());
    r
}

fn build_error(msg: &str) -> Vec<u8> {
    let mut e = vec![0xffu8]; // ERR 包
    e.extend_from_slice(msg.as_bytes());
    e
}

/// 极简初始握手（Protocol::10），mysql_native_password。仅骨架，字段为最小
/// 可解析集；完整能力协商/字符集/插件名偏移待二期补全。
fn build_initial_handshake(salt: &[u8; 20]) -> Vec<u8> {
    let mut p = Vec::new();
    p.push(0x0a); // Protocol::10
    p.extend_from_slice(b"PKS-MyWire-0.1\0");
    p.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]); // thread_id (4)
    p.extend_from_slice(&salt[0..8]); // 盐前半
    p.push(0x00); // filler
    p.extend_from_slice(&[0x21, 0xf7]); // 能力低位 CLIENT_PROTOCOL_41|SECURE_CONNECTION
    p.push(0x00); // charset
    p.extend_from_slice(&[0x00, 0x00]); // status flags
    p.extend_from_slice(&[0x00, 0x00]); // 能力高位
    p.push(0x15); // auth-plugin-data 长度
    p.extend_from_slice(&[0x00; 10]); // reserved
    p.extend_from_slice(&salt[8..20]); // 盐后半
    p.push(0x00);
    p.extend_from_slice(b"mysql_native_password\0");
    p
}

/// 读尽当前连接剩余字节（一期不解析 HandshakeResponse 体，仅丢弃）。
async fn discard_rest(sock: &mut TcpStream) -> std::io::Result<()> {
    let mut buf = [0u8; 1024];
    loop {
        match sock.read(&mut buf).await {
            Ok(0) => return Ok(()),
            Ok(_) => continue,
            Err(e) => return Err(e),
        }
    }
}
