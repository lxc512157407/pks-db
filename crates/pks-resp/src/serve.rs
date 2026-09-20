//! RESP TCP 服务：监听 + 每连接 spawn + 命令循环。
//!
//! 与 pks-pgwire serve.rs 同构（pgwire 是它的图纸）：配置结构 + serve/serve_on 两入口。

use std::sync::Arc;

use tokio::net::TcpListener;

use pks_bitcask::bitcask::engine::PksEngine;

use crate::codec::{read_command, write_reply};
use crate::handlers::RespHandler;

/// RESP 端点配置（默认关闭——不调用 serve 不启动，零开销）。
#[derive(Debug, Clone)]
pub struct RespConfig {
    /// 监听地址。默认 `127.0.0.1:7639`（Redis 6379 加 1300 偏移，避免与真 Redis 冲突）。
    pub addr: String,
}

impl Default for RespConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:7639".to_string(),
        }
    }
}

/// RESP 服务句柄（P1：直接持有引擎 Arc；P2 接 root server 装配时换 PksDb）
pub struct RespServer;

impl RespServer {
    /// ephemeral 冒烟入口（plan43 P1 验收路径）：独立内存实例
    pub async fn serve_ephemeral(addr: &str) -> std::io::Result<()> {
        let engine = Arc::new(PksEngine::open_ephemeral().map_err(io_other)?);
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind(addr).await?;
        tracing::info!(addr = %listener.local_addr().map(|a| a.to_string()).unwrap_or_default(), "RESP server listening (ephemeral)");
        Self::serve_listener(handler, listener).await
    }

    /// 挂既有引擎（P2 root server 装配用；测试用 127.0.0.1:0 拿临时端口）
    pub async fn serve(engine: Arc<PksEngine>, cfg: RespConfig) -> std::io::Result<()> {
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind(&cfg.addr).await?;
        Self::serve_listener(handler, listener).await
    }

    async fn serve_listener(handler: RespHandler, listener: TcpListener) -> std::io::Result<()> {
        loop {
            let (socket, peer) = match listener.accept().await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(error = %e, "RESP accept failed");
                    continue;
                }
            };
            let handler = handler.clone_shallow();
            tokio::spawn(async move {
                if let Err(e) = connection_loop(socket, &handler).await {
                    tracing::debug!(peer = %peer, error = %e, "RESP connection closed");
                }
            });
        }
        #[allow(unreachable_code)]
        Ok(())
    }
}

/// 单连接命令循环：读命令 → dispatch → 写响应；QUIT/IO 错误/协议错 → 关连接
async fn connection_loop(
    socket: tokio::net::TcpStream,
    handler: &RespHandler,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut r, mut w) = socket.into_split();

    loop {
        // codec 直接读流（P1 不做 BufReader 复用——每命令一次 syscall 量级足够冒烟）
        let cmd = read_command(&mut r).await?;
        let Some(cmd) = cmd else {
            return Ok(()); // 对端关闭
        };
        let is_quit = cmd.name() == "quit";
        let reply = handler.dispatch(&cmd);
        write_reply(&mut w, &reply).await?;
        if is_quit {
            // QUIT 先回 +OK 再关（Redis 契约）
            let _ = w.shutdown().await;
            return Ok(());
        }
    }
}

fn io_other(e: pks_bitcask::bitcask::EngineError) -> std::io::Error {
    std::io::Error::other(format!("engine open failed: {e:?}"))
}

impl RespHandler {
    /// 浅克隆（engine Arc 克隆）
    fn clone_shallow(&self) -> Self {
        Self::new(std::sync::Arc::clone(&self.engine))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_default() {
        let cfg = RespConfig::default();
        assert_eq!(cfg.addr, "127.0.0.1:7639");
    }

    /// 端到端冒烟：起内存服务 → TCP 客户端 PING/SET/GET → 断言字节
    ///（redis-cli 验收的等价自动化版——不依赖外部二进制）
    #[tokio::test]
    async fn tcp_end_to_end_smoke() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();

        // PING（Array 帧）
        sock.write_all(b"*1\r\n$4\r\nPING\r\n").await.unwrap();
        let mut buf = [0u8; 64];
        let n = sock.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"+PONG\r\n");

        // SET / GET
        sock.write_all(b"*3\r\n$3\r\nSET\r\n$2\r\nkk\r\n$2\r\nvv\r\n")
            .await
            .unwrap();
        let n = sock.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"+OK\r\n");

        sock.write_all(b"*2\r\n$3\r\nGET\r\n$2\r\nkk\r\n").await.unwrap();
        let n = sock.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"$2\r\nvv\r\n");

        // inline 路径（telnet 等价）
        sock.write_all(b"PING\r\n").await.unwrap();
        let n = sock.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"+PONG\r\n");
    }

    /// QUIT：回 +OK 后服务端关连接（read 返 0）
    #[tokio::test]
    async fn quit_closes_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        sock.write_all(b"*1\r\n$4\r\nQUIT\r\n").await.unwrap();
        let mut buf = [0u8; 64];
        let n = sock.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"+OK\r\n");
        let n = sock.read(&mut buf).await.unwrap();
        assert_eq!(n, 0, "QUIT 后连接应关闭");
    }
}

#[cfg(test)]
mod p1_acceptance_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// P1 验收（in-proc 版）：对齐 py-redis 脚本 15 项检查的完整命令面。
    /// 外部客户端（py-redis/redis-cli）验收路径见 examples/resp_p1_smoke.rs——
    /// 注意 Git Bash 会话内 loopback connect 有环境级拦截（2026-09-20 实测
    /// python→python 自连同超时），跨进程验收需在 PowerShell 原生终端跑。
    #[tokio::test]
    async fn p1_full_command_surface() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();

        // 辅助：发命令（RESP Array 帧）收响应
        async fn roundtrip(
            sock: &mut tokio::net::TcpStream,
            args: &[&str],
        ) -> Vec<u8> {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut frame = format!("*{}\r\n", args.len()).into_bytes();
            for a in args {
                frame.extend_from_slice(format!("${}\r\n{}\r\n", a.len(), a).as_bytes());
            }
            sock.write_all(&frame).await.unwrap();
            let mut chunk = [0u8; 1024];
            let n = sock.read(&mut chunk).await.unwrap();
            chunk[..n].to_vec()
        }

        // PING → +PONG
        assert_eq!(roundtrip(&mut sock, &["PING"]).await, b"+PONG\r\n");
        // ECHO hello → $5 hello
        assert_eq!(roundtrip(&mut sock, &["ECHO", "hello"]).await, b"$5\r\nhello\r\n");
        // SET/GET
        assert_eq!(roundtrip(&mut sock, &["SET", "k1", "v1"]).await, b"+OK\r\n");
        assert_eq!(roundtrip(&mut sock, &["GET", "k1"]).await, b"$2\r\nv1\r\n");
        // GET missing → nil
        assert_eq!(roundtrip(&mut sock, &["GET", "nope"]).await, b"$-1\r\n");
        // EXISTS 2/3
        assert_eq!(
            roundtrip(&mut sock, &["SET", "k2", "v2"]).await,
            b"+OK\r\n"
        );
        assert_eq!(
            roundtrip(&mut sock, &["EXISTS", "k1", "k2", "zzz"]).await,
            b":2\r\n"
        );
        // DBSIZE
        assert_eq!(roundtrip(&mut sock, &["DBSIZE"]).await, b":2\r\n");
        // DEL
        assert_eq!(roundtrip(&mut sock, &["DEL", "k1"]).await, b":1\r\n");
        assert_eq!(roundtrip(&mut sock, &["GET", "k1"]).await, b"$-1\r\n");
        assert_eq!(roundtrip(&mut sock, &["DBSIZE"]).await, b":1\r\n");
        // SELECT 0 / COMMAND / QUIT
        assert_eq!(roundtrip(&mut sock, &["SELECT", "0"]).await, b"+OK\r\n");
        let cmd_reply = roundtrip(&mut sock, &["COMMAND"]).await;
        assert_eq!(&cmd_reply[..2], b"*1");
        assert_eq!(roundtrip(&mut sock, &["QUIT"]).await, b"+OK\r\n");
    }

    /// SCAN TCP 面：游标 0 + 键集（顺序无关）
    #[tokio::test]
    async fn p1_scan_over_tcp() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        for k in ["a", "b"] {
            let mut frame = format!("*3\r\n$3\r\nSET\r\n$1\r\n{k}\r\n$1\r\nv\r\n").into_bytes();
            sock.write_all(&frame).await.unwrap();
            frame.clear();
            let mut chunk = [0u8; 256];
            let _ = sock.read(&mut chunk).await.unwrap();
        }
        sock.write_all(b"*2\r\n$4\r\nSCAN\r\n$1\r\n0\r\n").await.unwrap();
        let mut chunk = [0u8; 1024];
        let n = sock.read(&mut chunk).await.unwrap();
        let s = String::from_utf8_lossy(&chunk[..n]).to_string();
        assert!(s.contains("$1\r\n0\r\n"), "游标 0：{s}");
        assert!(s.contains("$1\r\na\r\n") && s.contains("$1\r\nb\r\n"), "键集：{s}");
    }
}
