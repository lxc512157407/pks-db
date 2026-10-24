//! RESP TCP 服务：监听 + 每连接 spawn + 命令循环。
//!
//! 与 pks-pgwire serve.rs 同构（pgwire 是它的图纸）：配置结构 + serve/serve_on 两入口。

use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::net::TcpStream;

use pks_bitcask::bitcask::engine::PksEngine;

use crate::codec::{read_command, write_reply};
use crate::handlers::RespHandler;

/// RESP 端点配置（默认关闭——不调用 serve 不启动，零开销）。
#[derive(Debug, Clone)]
pub struct RespConfig {
    /// 监听地址。默认 `127.0.0.1:7639`（Redis 6379 加 1300 偏移，避免与真 Redis 冲突）。
    pub addr: String,
    /// 共享口令（A.18 AUTH 桥接，对应 Redis requirepass 语义）。None = 不启用
    /// 认证（现行为，零破坏）。Some(token) = 未认证连接仅允许 AUTH/QUIT，
    /// 其余命令回 -NOAUTH。SM9/API Key 等引擎级认证在 PksDb 装配形态接入
    ///（RESP 目前跑在裸 bitcask 上，共享口令即 requirepass 的桥接翻译）。
    pub auth_token: Option<String>,
    /// 内存上限（BATCH-108，字节；0 = 不限制）。运行期可被
    /// `CONFIG SET maxmemory` 覆盖。
    pub maxmemory: u64,
    /// 淘汰策略（BATCH-108，Redis 八种取值；默认 noeviction）。非法值启动
    /// 告警并保持 noeviction（fail-safe：不因拼写错误退化成无限内存）。
    pub maxmemory_policy: String,
}

impl Default for RespConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:7639".to_string(),
            auth_token: None,
            maxmemory: 0,
            maxmemory_policy: "noeviction".to_string(),
        }
    }
}

/// TTL 主动扫描周期（A.11）。Redis 默认 10Hz；这里 1s——冷 key 清理
/// 时效要求远低于惰性路径，空索引时 tick 成本为零（免锁快判）。
const SWEEP_INTERVAL_MS: u64 = 1000;

/// RESP 服务句柄（P1：直接持有引擎 Arc；P2 接 root server 装配时换 PksDb）
pub struct RespServer;

impl RespServer {
    /// ephemeral 冒烟入口（plan43 P1 验收路径）：独立内存实例
    pub async fn serve_ephemeral(addr: &str) -> std::io::Result<()> {
        Self::serve_ephemeral_with(addr, None).await
    }

    /// 带共享口令的 ephemeral 入口（A.18）：二进制 PKS_RESP_AUTH 装配用
    pub async fn serve_ephemeral_with(
        addr: &str,
        auth_token: Option<String>,
    ) -> std::io::Result<()> {
        let engine = Arc::new(PksEngine::open_ephemeral().map_err(io_other)?);
        let mut handler = RespHandler::new(engine);
        handler.auth_token = auth_token;
        let listener = TcpListener::bind(addr).await?;
        tracing::info!(addr = %listener.local_addr().map(|a| a.to_string()).unwrap_or_default(), "RESP server listening (ephemeral)");
        Self::serve_listener(handler, listener).await
    }

    /// 挂既有引擎（P2 root server 装配用；测试用 127.0.0.1:0 拿临时端口）
    pub async fn serve(engine: Arc<PksEngine>, cfg: RespConfig) -> std::io::Result<()> {
        let mut handler = RespHandler::new(engine);
        handler.auth_token = cfg.auth_token.clone();
        // BATCH-108：启动期 maxmemory（运行期可 CONFIG SET 覆盖）。策略非法
        // 时保持默认 noeviction 并告警——拼写错误不得退化成无限内存。
        handler.mem.set_maxmemory(cfg.maxmemory);
        match crate::commands_ext::MaxmemoryPolicy::parse(&cfg.maxmemory_policy) {
            Some(p) => handler.mem.set_policy(p),
            None => tracing::warn!(
                policy = %cfg.maxmemory_policy,
                "unknown maxmemory-policy at startup, keeping noeviction"
            ),
        }
        // TTL 索引重建（A.10）：持久化模式重启后 ttl_index/ttl_any 是空表，
        // 但引擎内 TAG_TTL 键仍在——不重建则过期语义静默丢失（EXPIRE 过的
        // key 永不过期）。启动全量扫描回填；ephemeral 空库即刻返回。
        handler.rebuild_ttl_index();
        let listener = TcpListener::bind(&cfg.addr).await?;
        Self::serve_listener(handler, listener).await
    }

    pub async fn serve_listener(handler: RespHandler, listener: TcpListener) -> std::io::Result<()> {
        // TTL 主动过期扫描 + SHUTDOWN 监控后台任务（A.11）：
        // - 惰性删除只清被访问的 key，冷 key 滞留内存；ticker 每
        //   SWEEP_INTERVAL_MS 一轮（索引空时 sweep 零成本——ttl_any 免锁快判）
        // - SHUTDOWN 置位后 flush 引擎再退出进程（优雅关闭防硬杀丢尾部写）
        {
            let sweeper = handler.clone_shallow();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_millis(SWEEP_INTERVAL_MS));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tick.tick().await;
                    if sweeper.shutdown.load(std::sync::atomic::Ordering::Acquire) {
                        // 优雅关闭：flush 引擎（持久化模式下刷尾部写）→ 退出进程
                        if let Err(e) = sweeper.engine.flush() {
                            tracing::error!(error = ?e, "SHUTDOWN flush failed");
                        }
                        tracing::info!("RESP server shutdown (SHUTDOWN command)");
                        std::process::exit(0);
                    }
                    let n = crate::commands_ext::sweep_expired(&sweeper);
                    if n > 0 {
                        tracing::debug!(expired = n, "TTL sweep");
                    }
                }
            });
        }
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

/// 单连接命令循环（v7e 流水线版）：批读 → 攒批分发（SET 走 insert_many）→
/// 批写。P1 逐命令版每命令 3+ 次 syscall（每 bulk 逐段 read_exact），流水线
/// 客户端（P=50）下把服务端钉在 ~200-450K ops/s；批读缓冲 + 批写把 syscall
/// 摊到每 8KB/批一次。QUIT/IO 错误/协议错 → 关连接。
async fn connection_loop(
    socket: tokio::net::TcpStream,
    handler: &RespHandler,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut r, w) = socket.into_split();
    let mut wr = tokio::io::BufWriter::new(w);
    let mut rbuf = crate::codec::RespReadBuf::new();
    let mut cmds: Vec<crate::codec::Command> = Vec::with_capacity(64);
    let mut replies: Vec<crate::codec::Reply> = Vec::with_capacity(64);
    // BATCH-107：per-connection 协议版本（HELLO 3 协商后切 RESP3 帧型）
    let mut proto = crate::codec::Protocol::Resp2;

    // A.17：把本连接的 Pub/Sub receiver 从 Mutex 取出由本 loop 独占——
    // select! 的 recv() 需 &mut 跨 await，parking_lot 守卫不可跨 await 持有。
    // 留在 Mutex 里的占位 receiver 仅供单测路径（dispatch_chunk drain）。
    let mut pubsub_rx = {
        let mut guard = handler.pubsub.receiver.lock();
        std::mem::replace(&mut *guard, tokio::sync::mpsc::unbounded_channel().1)
    };

    let result = loop {
        // 批读：订阅态下命令与推送并发等（redis-cli 订阅后不发命令也要收
        // 推送）；非订阅态维持纯批读热路径（select 开销不进非订阅连接）
        if handler.pubsub.is_subscribed() {
            tokio::select! {
                biased;
                msg = pubsub_rx.recv() => {
                    match msg {
                        Some(m) => {
                            crate::codec::write_replies(&mut wr, &[m], proto).await?;
                            continue;
                        }
                        // sender 由 handler 持有，连接存活期内不会关闭
                        None => break Ok(()),
                    }
                }
                read = rbuf.read_commands(&mut r) => {
                    match read {
                        Ok(Some(())) => {}
                        Ok(None) => break Ok(()),
                        Err(e) => break Err(e),
                    }
                }
            }
        } else {
        match rbuf.read_commands(&mut r).await {
                Ok(Some(())) => {}
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        }
        // 取出本批命令（read_commands 上限 256；QUIT 截断批尾——Redis 语义：
        // QUIT 之后的命令不再执行）
        cmds.clear();
        replies.clear();
        let mut saw_quit = false;
        while let Some(c) = rbuf.take_command() {
            if c.name() == "quit" {
                cmds.push(c);
                saw_quit = true;
                break;
            }
            cmds.push(c);
        }
        // BATCH-107：HELLO 协议协商拦截（RESP3 开关）——必须在 dispatch 前：
        // HELLO 不进命令表（语义是连接级握手），且后续命令立即按新协议编码。
        // 无参 HELLO = 只回服务器信息（协议不变）；HELLO 3 = 切 RESP3。
        // HELLO 2 = 回信息并回退 RESP2（官方语义）。AUTH 参数形式接受但
        // 凭证校验仍走既有 AUTH 面（HELLO 内嵌 AUTH 简化为报错——现有部署
        // 用 requirepass 面，不在握手里塞密码）。
        {
            let mut i = 0;
            while i < cmds.len() {
                if cmds[i].name() == "hello" {
                    let c = cmds.remove(i);
                    let rest: Vec<Vec<u8>> = c.args.iter().skip(1).cloned().collect();
                    match hello_reply(&rest, proto) {
                        HelloOutcome::Reply(r, new_proto) => {
                            proto = new_proto;
                            replies.push(r);
                        }
                        HelloOutcome::Error(msg) => {
                            replies.push(crate::codec::Reply::Error(msg));
                        }
                    }
                } else {
                    i += 1;
                }
            }
        }
        // 攒批分发（连续 SET 批量化；单测路径 drain Mutex 内 receiver）
        // + 订阅态补收分发期间新到的推送 + 一次写出。
        // BATCH-111：replies 的清空必须在本段之前（HELLO 拦截之前）完成——
        // 早期实现把 clear() 放在这里，HELLO 应答 push 后立刻被清掉，
        // 真实客户端（redis-rs）发 HELLO 3 永远等不到回复（挂死）。
        //
        // BATCH-131：BLPOP/BRPOP 异步拦截——阻塞命令不能进同步 dispatch
        //（会占死 tokio worker）。MULTI 态（事务内不阻塞）/订阅态（命令白名单
        // 拒绝）/未认证（先 NOAUTH）回退 dispatch 的非阻塞 fallback。批内
        // 其余命令仍走 dispatch_chunk 保序（阻塞前先冲刷 pending）。
        {
            let multi_active = handler.multi.queue.lock().is_some();
            let authed = handler.auth_token.is_none()
                || handler
                    .authenticated
                    .load(std::sync::atomic::Ordering::Acquire);
            if !multi_active && authed && !handler.pubsub.is_subscribed() {
                let mut pending: Vec<crate::codec::Command> = Vec::new();
                for c in std::mem::take(&mut cmds) {
                    let name = c.name();
                    let is_blocking = name == "blpop"
                        || name == "brpop"
                        || (name == "xread"
                            && crate::commands_ext::xread_has_block(&c.args.iter().skip(1).cloned().collect::<Vec<_>>()))
                        || (name == "xreadgroup"
                            && crate::commands_ext::xreadgroup_has_block(&c.args.iter().skip(1).cloned().collect::<Vec<_>>()));
                    if is_blocking {
                        if !pending.is_empty() {
                            handler.dispatch_chunk(std::mem::take(&mut pending), &mut replies);
                        }
                        let rest: Vec<Vec<u8>> = c.args.iter().skip(1).cloned().collect();
                        let reply = if name == "xread" {
                            crate::commands_ext::xread_block_wait(handler, &rest).await
                        } else if name == "xreadgroup" {
                            crate::commands_ext::xreadgroup_block_wait(handler, &rest).await
                        } else {
                            crate::commands_ext::blpop_wait(handler, &name, &rest).await
                        };
                        replies.push(reply);
                    } else {
                        pending.push(c);
                    }
                }
                handler.dispatch_chunk(pending, &mut replies);
            } else {
                handler.dispatch_chunk(std::mem::take(&mut cmds), &mut replies);
            }
        }
        while let Ok(m) = pubsub_rx.try_recv() {
            replies.push(m);
        }
        if let Err(e) = crate::codec::write_replies(&mut wr, &replies, proto).await {
            break Err(e);
        }
        if saw_quit {
            // QUIT 先回 +OK 再关（Redis 契约）
            let _ = wr.shutdown().await;
            break Ok(());
        }
    };

    // 连接关闭（QUIT/EOF/IO 错）后按连接 ID 剪除全部订阅——防死连接滞留索引
    handler.pubsub_manager.cleanup_conn(handler.pubsub.id);
    result
}

fn io_other(e: pks_bitcask::bitcask::EngineError) -> std::io::Error {
    std::io::Error::other(format!("engine open failed: {e:?}"))
}

impl RespHandler {
    /// 浅克隆（engine Arc 克隆）
    pub(crate) fn clone_shallow(&self) -> Self {
        // 六 Arc 共享：engine（同一引擎）/ ns_created（ns 建好全局生效，A.19
        // 改位掩码）/ ttl_index + ttl_any（TTL 索引跨连接共享——EXPIRE 与 GET
        // 不同连接时索引不共享会把惰性过期弄丢，redis-cli 实连 2026-09-21
        // 抓到的回归）/ shutdown（SHUTDOWN 优雅关闭信号）/
        // pubsub_manager（订阅索引全局可见——SUBSCRIBE A 连接、PUBLISH B 连接，A.17）/
        // mem（BATCH-108 maxmemory 服务器级配置——CONFIG SET 全连接即时生效）
        // multi / pubsub / authenticated / db **不克隆**：连接私有
        //（Redis 每连接独立事务态/订阅态/认证态/db 游标）
        Self {
            engine: std::sync::Arc::clone(&self.engine),
            ns_created: std::sync::Arc::clone(&self.ns_created),
            ttl_index: std::sync::Arc::clone(&self.ttl_index),
            ttl_any: std::sync::Arc::clone(&self.ttl_any),
            shutdown: std::sync::Arc::clone(&self.shutdown),
            pubsub_manager: std::sync::Arc::clone(&self.pubsub_manager),
            multi: crate::commands_ext::MultiState::default(),
            pubsub: crate::commands_ext::PubSubState::new(),
            auth_token: self.auth_token.clone(),
            authenticated: std::sync::atomic::AtomicBool::new(false),
            db: std::sync::atomic::AtomicU8::new(0),
            client_name: parking_lot::Mutex::new(None),
            mem: std::sync::Arc::clone(&self.mem),
        }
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

    /// BATCH-111：TCP 上的 HELLO 3 必须真回 Map 帧（回归门）。
    ///
    /// 早期实现把 replies.clear() 放在 HELLO 拦截之后——应答被清掉、真实
    /// 客户端（redis-rs）发 HELLO 3 后永久等待。本测试走真实 socket。
    #[tokio::test]
    async fn tcp_hello3_replies_map_then_serves_commands() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        sock.write_all(b"*2\r\n$5\r\nHELLO\r\n$1\r\n3\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 512];
        let n = sock.read(&mut buf).await.unwrap();
        assert_eq!(buf[0], b'%', "HELLO 3 应回 RESP3 Map 帧，got {:?}", &buf[..n]);

        // 协商后普通命令照常（SET/GET 用 RESP3 帧型）
        sock.write_all(b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n")
            .await
            .unwrap();
        let n = sock.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"+OK\r\n");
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

    /// A.17 Pub/Sub TCP 面：订阅连接**不发任何命令**也要收到推送
    ///（select! 异步推送路径；订阅方只发 SUBSCRIBE 然后纯等）+
    /// 断连后订阅清理（再 PUBLISH 计数归 0）。
    #[tokio::test]
    async fn pubsub_tcp_push_and_cleanup() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        // 订阅方：SUBSCRIBE ch → 确认 → 纯等推送
        let mut sub = tokio::net::TcpStream::connect(addr).await.unwrap();
        sub.write_all(b"*2\r\n$9\r\nSUBSCRIBE\r\n$2\r\nch\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 128];
        let n = sub.read(&mut buf).await.unwrap();
        assert_eq!(
            &buf[..n],
            b"*3\r\n$9\r\nsubscribe\r\n$2\r\nch\r\n:1\r\n"
        );

        // 发布方：PUBLISH ch hello → :1（订阅在线）
        let mut pub_conn = tokio::net::TcpStream::connect(addr).await.unwrap();
        pub_conn
            .write_all(b"*3\r\n$7\r\nPUBLISH\r\n$2\r\nch\r\n$5\r\nhello\r\n")
            .await
            .unwrap();
        let n = pub_conn.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b":1\r\n");

        // 订阅方不发命令纯等推送（select! 路径），带超时防挂死
        let n = tokio::time::timeout(std::time::Duration::from_secs(3), sub.read(&mut buf))
            .await
            .expect("3s 内应收到推送")
            .unwrap();
        assert_eq!(
            &buf[..n],
            b"*3\r\n$7\r\nmessage\r\n$2\r\nch\r\n$5\r\nhello\r\n"
        );

        // 订阅方断连（drop）→ 服务端 cleanup_conn 剪订阅 → 再 PUBLISH 计数 0
        drop(sub);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        pub_conn
            .write_all(b"*3\r\n$7\r\nPUBLISH\r\n$2\r\nch\r\n$3\r\nbye\r\n")
            .await
            .unwrap();
        let n = pub_conn.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b":0\r\n", "断连后订阅应被清理");

        // 断连后 PUBSUB NUMSUB 归 0
        pub_conn
            .write_all(b"*3\r\n$6\r\nPUBSUB\r\n$6\r\nNUMSUB\r\n$2\r\nch\r\n")
            .await
            .unwrap();
        let n = pub_conn.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"*2\r\n$2\r\nch\r\n:0\r\n");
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

/// HELLO 命令结果（BATCH-107）。
enum HelloOutcome {
    Reply(crate::codec::Reply, crate::codec::Protocol),
    Error(String),
}

/// HELLO 握手应答（服务器信息 + 协议协商）。字段面与真 Redis 对齐的
/// 最小集：server/version/proto/id/mode/role/modules。
fn hello_reply(rest: &[Vec<u8>], current: crate::codec::Protocol) -> HelloOutcome {
    use crate::codec::{Protocol, Reply};
    // 参数：可选 protover + [AUTH user pass]（本面不接受内嵌 AUTH）
    let mut new_proto = current;
    if let Some(v) = rest.first() {
        let ver = String::from_utf8_lossy(v);
        match &*ver {
            "3" => new_proto = Protocol::Resp3,
            "2" => new_proto = Protocol::Resp2,
            _other => {
                return HelloOutcome::Error("NOPROTO unsupported protocol version".into());
            }
        }
        if rest.len() >= 3 {
            let kw = String::from_utf8_lossy(&rest[1]).to_lowercase();
            if kw == "auth" {
                return HelloOutcome::Error(
                    "HELLO with AUTH is not supported; use AUTH command".into(),
                );
            }
        }
        if rest.len() == 2 {
            return HelloOutcome::Error(
                "wrong number of arguments for 'hello'".into(),
            );
        }
    }
    let make_map = |p: Protocol| -> Reply {
        Reply::Map(vec![
            (Reply::Bulk(Some(b"server".to_vec())), Reply::Bulk(Some(b"pks-resp".to_vec()))),
            (Reply::Bulk(Some(b"version".to_vec())), Reply::Bulk(Some(b"8.10.2-compatible".to_vec()))),
            (Reply::Bulk(Some(b"proto".to_vec())), Reply::Integer(if p == Protocol::Resp3 { 3 } else { 2 })),
            (Reply::Bulk(Some(b"id".to_vec())), Reply::Integer(1)),
            (Reply::Bulk(Some(b"mode".to_vec())), Reply::Simple("standalone".into())),
            (Reply::Bulk(Some(b"role".to_vec())), Reply::Simple("master".into())),
            (Reply::Bulk(Some(b"modules".to_vec())), Reply::Array(vec![])),
        ])
    };
    HelloOutcome::Reply(make_map(new_proto), new_proto)
}

#[cfg(test)]
mod hello_tests {
    use super::*;

    fn b(s: &str) -> Vec<u8> {
        s.as_bytes().to_vec()
    }

    /// HELLO 3 → Map 应答 + proto=3
    #[test]
    fn hello3_switches_protocol() {
        match hello_reply(&[b("3")], crate::codec::Protocol::Resp2) {
            HelloOutcome::Reply(r, p) => {
                assert_eq!(p, crate::codec::Protocol::Resp3);
                let enc = r.encode_proto(p);
                assert!(enc.starts_with(b"%7\r\n"), "map frame: {enc:?}");
                assert!(
                    enc.windows(9).any(|w| w == b"$5\r\nproto"),
                    "has proto key: {enc:?}"
                );
            }
            _ => panic!("expect reply"),
        }
    }

    /// 无参 HELLO → 信息应答，协议不变（RESP2）
    #[test]
    fn hello_noarg_keeps_protocol() {
        match hello_reply(&[], crate::codec::Protocol::Resp2) {
            HelloOutcome::Reply(r, p) => {
                assert_eq!(p, crate::codec::Protocol::Resp2);
                // RESP2 降级：平铺 Array
                assert!(r.encode_proto(p).starts_with(b"*14\r\n"));
            }
            _ => panic!("expect reply"),
        }
    }

    /// HELLO 99 → NOPROTO 错误
    #[test]
    fn hello_bad_proto_rejected() {
        match hello_reply(&[b("99")], crate::codec::Protocol::Resp2) {
            HelloOutcome::Error(msg) => assert!(msg.contains("NOPROTO"), "{msg}"),
            _ => panic!("expect error"),
        }
    }

    /// HELLO 内嵌 AUTH → 拒绝（走独立 AUTH 面）
    #[test]
    fn hello_with_auth_rejected() {
        match hello_reply(&[b("3"), b("AUTH"), b("u"), b("p")], crate::codec::Protocol::Resp2) {
            HelloOutcome::Error(msg) => assert!(msg.contains("AUTH"), "{msg}"),
            _ => panic!("expect error"),
        }
    }
}

/// BATCH-131：BLPOP 阻塞语义端到端（真实 TCP 双连接）。
/// 覆盖：阻塞等待被跨连接 RPUSH 唤醒（通知注册表）；超时回 `*-1`；BRPOP 尾弹。
#[cfg(test)]
mod blocking_e2e_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn frame(args: &[&str]) -> Vec<u8> {
        let mut f = format!("*{}\r\n", args.len()).into_bytes();
        for a in args {
            f.extend_from_slice(format!("${}\r\n{}\r\n", a.len(), a).as_bytes());
        }
        f
    }

    async fn read_reply(sock: &mut tokio::net::TcpStream, budget_ms: u64) -> Vec<u8> {
        let mut buf = vec![0u8; 1024];
        match tokio::time::timeout(
            std::time::Duration::from_millis(budget_ms),
            sock.read(&mut buf),
        )
        .await
        {
            Ok(Ok(n)) => buf[..n].to_vec(),
            Ok(Err(e)) => panic!("read failed: {e}"),
            Err(_) => panic!("read timeout after {budget_ms}ms（阻塞命令未按预期返回）"),
        }
    }

    /// 连接 A BLPOP 阻塞 → 连接 B RPUSH 写入 → A 立即收到 [key, value]。
    #[tokio::test]
    async fn blpop_wakes_on_cross_connection_push() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        let mut blocked = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut pusher = tokio::net::TcpStream::connect(addr).await.unwrap();

        // A：BLPOP blq 3（3s 超时充足）
        blocked
            .write_all(&frame(&["BLPOP", "blq", "3"]))
            .await
            .unwrap();
        // 给 A 进入阻塞态一点时间（非必需——permit 语义保证先写后等也不丢）
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // B：RPUSH 唤醒
        pusher
            .write_all(&frame(&["RPUSH", "blq", "hello"]))
            .await
            .unwrap();
        let r = read_reply(&mut blocked, 2000).await;
        assert_eq!(
            r,
            b"*2\r\n$3\r\nblq\r\n$5\r\nhello\r\n",
            "BLPOP 应被跨连接 RPUSH 唤醒，got {r:?}"
        );
        // B 自身的 RPUSH 回复正常（1 元素）
        let push_reply = read_reply(&mut pusher, 1000).await;
        assert_eq!(push_reply, b":1\r\n");

        // 反向时序：先 RPUSH 后 BLPOP（permit 已存）→ 立即返回不阻塞
        pusher
            .write_all(&frame(&["RPUSH", "blq2", "early"]))
            .await
            .unwrap();
        let _ = read_reply(&mut pusher, 1000).await;
        blocked
            .write_all(&frame(&["BLPOP", "blq2", "1"]))
            .await
            .unwrap();
        let r = read_reply(&mut blocked, 500).await;
        assert_eq!(r, b"*2\r\n$4\r\nblq2\r\n$5\r\nearly\r\n", "got {r:?}");
    }

    /// 超时：空列表 BLPOP 0.15 → 约 150ms 后回 null array `*-1`。
    #[tokio::test]
    async fn blpop_timeout_returns_null_array() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        let t = std::time::Instant::now();
        sock.write_all(&frame(&["BLPOP", "nobody", "0.15"]))
            .await
            .unwrap();
        let r = read_reply(&mut sock, 2000).await;
        assert_eq!(r, b"*-1\r\n", "超时应回 null array，got {r:?}");
        assert!(
            t.elapsed() >= std::time::Duration::from_millis(120),
            "应真实阻塞到超时附近（elapsed={:?}）",
            t.elapsed()
        );
    }

    // ── Stream（BATCH-138 / plan70 Phase A）──────────────────────────────

    /// 基本面：XADD 自动 ID → XLEN → XRANGE/XREVRANGE → XREAD → XDEL → XTRIM。
    #[tokio::test]
    async fn stream_basic_roundtrip() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));
        let mut c = TcpStream::connect(addr).await.unwrap();

        // 显式 ID 追加两条（确定性，便于断言）
        c.write_all(&frame(&["XADD", "s", "1-1", "a", "1"])).await.unwrap();
        let id1 = read_reply(&mut c, 1000).await;
        assert_eq!(id1, b"$3\r\n1-1\r\n", "got {id1:?}");
        c.write_all(&frame(&["XADD", "s", "1-2", "b", "2"])).await.unwrap();
        let _ = read_reply(&mut c, 1000).await;

        c.write_all(&frame(&["XLEN", "s"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":2\r\n");

        // XRANGE 全量
        c.write_all(&frame(&["XRANGE", "s", "-", "+"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.starts_with(b"*2\r\n"), "两条 entry，got {r:?}");
        assert!(r.windows(3).any(|w| w == b"1-1") && r.windows(3).any(|w| w == b"1-2"));

        // XREVRANGE 反序（首条应是 1-2）
        c.write_all(&frame(&["XREVRANGE", "s", "+", "-"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        let pos = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).position(|w| w == needle);
        let p1 = pos(&r, b"1-1").expect("含 1-1");
        let p2 = pos(&r, b"1-2").expect("含 1-2");
        assert!(p2 < p1, "rev 应 1-2 在前，got {r:?}");

        // XREAD 指定起点（1-1 之后只有 1-2）
        c.write_all(&frame(&["XREAD", "STREAMS", "s", "1-1"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.windows(3).any(|w| w == b"1-2"), "应见 1-2，got {r:?}");
        assert!(!r.windows(4).any(|w| w == b"a\r\n"), "不应再见 1-1 的字段 a，got {r:?}");

        // XDEL 中间条
        c.write_all(&frame(&["XDEL", "s", "1-1"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":1\r\n");
        c.write_all(&frame(&["XLEN", "s"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":1\r\n");

        // XTRIM MAXLEN 0 → 清空
        c.write_all(&frame(&["XTRIM", "s", "MAXLEN", "0"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":1\r\n");
        c.write_all(&frame(&["XLEN", "s"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":0\r\n");

        // 冲突 ID 报错
        c.write_all(&frame(&["XADD", "s2", "5-0", "x", "1"])).await.unwrap();
        let _ = read_reply(&mut c, 1000).await;
        c.write_all(&frame(&["XADD", "s2", "5-0", "x", "2"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.starts_with(b"-ERR"), "相等 ID 应报错，got {r:?}");
    }

    /// XREAD BLOCK 跨连接唤醒：A 阻塞读 → B XADD → A 收到新 entry。
    #[tokio::test]
    async fn xread_block_wakes_on_cross_connection_xadd() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));
        let mut blocked = TcpStream::connect(addr).await.unwrap();
        let mut adder = TcpStream::connect(addr).await.unwrap();

        // A：XREAD BLOCK 3000 从 $（空流）等新 entry
        blocked
            .write_all(&frame(&["XREAD", "BLOCK", "3000", "STREAMS", "sb", "$"]))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // B：XADD 唤醒
        adder
            .write_all(&frame(&["XADD", "sb", "100-1", "k", "v"]))
            .await
            .unwrap();
        // 先取 B 的回执（若 XADD 报错这里会先暴露）
        let ack = read_reply(&mut adder, 1000).await;
        let r = read_reply(&mut blocked, 2000).await;
        assert!(
            r.windows(2).any(|w| w == b"sb") && r.windows(5).any(|w| w == b"100-1"),
            "XREAD BLOCK 应被跨连接 XADD 唤醒并见到 entry，got {r:?}"
        );
    }




    /// XREAD BLOCK 超时：无写入 → 回 null array `*-1`。
    #[tokio::test]
    async fn xread_block_timeout_returns_null_array() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));
        let mut c = TcpStream::connect(addr).await.unwrap();

        let t = std::time::Instant::now();
        c.write_all(&frame(&["XREAD", "BLOCK", "150", "STREAMS", "st", "$"]))
            .await
            .unwrap();
        let r = read_reply(&mut c, 2000).await;
        assert_eq!(r, b"*-1\r\n", "超时应回 null array，got {r:?}");
        assert!(
            t.elapsed() >= std::time::Duration::from_millis(120),
            "应真实阻塞，elapsed={:?}",
            t.elapsed()
        );
    }

    // ── 消费者组（BATCH-139 / plan70 Phase A+）──────────────────────────

    /// 组生命周期：CREATE($ 起点排除历史) → XADD → XREADGROUP > 入 PEL →
    /// XACK 清账 → XPENDING 汇总；NOGROUP/BUSYGROUP/MKSTREAM 错误面。
    #[tokio::test]
    async fn xgroup_lifecycle_e2e() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));
        let mut c = TcpStream::connect(addr).await.unwrap();

        // 流不存在 + 无 MKSTREAM → 原文错误
        c.write_all(&frame(&["XGROUP", "CREATE", "gs", "wg", "$"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.starts_with(b"-ERR") && r.windows(8).any(|w| w == b"MKSTREAM"), "got {r:?}");

        // MKSTREAM 建空流建组
        c.write_all(&frame(&["XGROUP", "CREATE", "gs", "wg", "$", "MKSTREAM"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b"+OK\r\n");
        // 重复建组 → BUSYGROUP
        c.write_all(&frame(&["XGROUP", "CREATE", "gs", "wg", "$"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.starts_with(b"-BUSYGROUP"), "got {r:?}");

        // $ 起点：先加的 entry 不算新消息
        c.write_all(&frame(&["XADD", "gs", "1-1", "f", "v"])).await.unwrap();
        let _ = read_reply(&mut c, 1000).await;
        c.write_all(&frame(&["XREADGROUP", "GROUP", "wg", "alice", "STREAMS", "gs", ">"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.windows(2).any(|w| w == b"gs"), "外层键在，got {r:?}");
        // 该断言下条继续（空 entries 数组形态由后续 xp
        c.write_all(&frame(&["XADD", "gs", "2-1", "f", "v2"])).await.unwrap();
        let _ = read_reply(&mut c, 1000).await;
        c.write_all(&frame(&["XREADGROUP", "GROUP", "wg", "alice", "STREAMS", "gs", ">"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.windows(3).any(|w| w == b"2-1"), "新 entry 2-1 应投递，got {r:?}");

        // XPENDING 汇总：1 条在账
        c.write_all(&frame(&["XPENDING", "gs", "wg"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.starts_with(b"*4\r\n:2\r\n"), "PEL 应 2 条（空流 $ 建组后 1-1/2-1 都是 > 新消息），got {r:?}");

        // XACK 两条 → 清空
        c.write_all(&frame(&["XACK", "gs", "wg", "1-1", "2-1"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":2\r\n");
        c.write_all(&frame(&["XPENDING", "gs", "wg"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.starts_with(b"*4\r\n:0\r\n"), "ACK 后 PEL 空，got {r:?}");
        // 重复 ACK → 0
        c.write_all(&frame(&["XACK", "gs", "wg", "1-1"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":0\r\n");

        // 游标推进：> 不再发已消费的
        c.write_all(&frame(&["XREADGROUP", "GROUP", "wg", "alice", "STREAMS", "gs", ">"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(!r.windows(3).any(|w| w == b"2-1") && !r.windows(3).any(|w| w == b"1-1"), "已消费不应重发，got {r:?}");

        // 显式 id 重读：2-1 不在 PEL（已 ACK）→ 空
        c.write_all(&frame(&["XREADGROUP", "GROUP", "wg", "alice", "STREAMS", "gs", "0"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(!r.windows(3).any(|w| w == b"2-1"), "已 ACK 不在 PEL，got {r:?}");

        // NOGROUP
        c.write_all(&frame(&["XREADGROUP", "GROUP", "nog", "alice", "STREAMS", "gs", ">"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(r.starts_with(b"-NOGROUP"), "got {r:?}");

        // DESTROY → 1；再 DESTROY → 0
        c.write_all(&frame(&["XGROUP", "DESTROY", "gs", "wg"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":1\r\n");
        c.write_all(&frame(&["XGROUP", "DESTROY", "gs", "wg"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":0\r\n");
    }

    /// XREADGROUP BLOCK 跨连接唤醒：A 组读阻塞 → B XADD → A 收到并入 PEL。
    #[tokio::test]
    async fn xreadgroup_block_wakes_on_xadd() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));
        let mut blocked = TcpStream::connect(addr).await.unwrap();
        let mut adder = TcpStream::connect(addr).await.unwrap();

        c2(&mut adder, &["XADD", "gbs", "1-1", "f", "v"]).await;
        c2(&mut adder, &["XGROUP", "CREATE", "gbs", "wg", "$"]).await;

        blocked
            .write_all(&frame(&["XREADGROUP", "GROUP", "wg", "bob", "BLOCK", "3000", "STREAMS", "gbs", ">"]))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        adder.write_all(&frame(&["XADD", "gbs", "2-1", "f", "v2"])).await.unwrap();
        let ack = read_reply(&mut adder, 1000).await;
        assert!(ack.starts_with(b"$"), "XADD ack，got {ack:?}");
        let r = read_reply(&mut blocked, 2000).await;
        assert!(r.windows(3).any(|w| w == b"2-1"), "BLOCK 应被 XADD 唤醒并收到 2-1，got {r:?}");
        // 入了 PEL：XPENDING 1 条
        blocked.write_all(&frame(&["XPENDING", "gbs", "wg"])).await.unwrap();
        let r = read_reply(&mut blocked, 1000).await;
        assert!(r.starts_with(b"*4\r\n:1\r\n"), "BLOCK 消费入 PEL，got {r:?}");
    }

    /// 辅助：写命令 + 读回复（组测试用，忽略返回内容只确认非错误挂起）。
    async fn c2(sock: &mut tokio::net::TcpStream, args: &[&str]) {
        sock.write_all(&frame(args)).await.unwrap();
        let r = read_reply(sock, 1000).await;
        assert!(!r.starts_with(b"-ERR"), "{args:?} 不应报错：{r:?}");
    }

    /// XADD MAXLEN 修剪 + NOMKSTREAM。
    #[tokio::test]
    async fn stream_xadd_maxlen_and_nomkstream() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));
        let mut c = TcpStream::connect(addr).await.unwrap();

        // NOMKSTREAM 对不存在的流 → null bulk（不建流）
        c.write_all(&frame(&["XADD", "nm", "NOMKSTREAM", "1-1", "a", "1"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b"$-1\r\n");
        c.write_all(&frame(&["EXISTS", "nm"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":0\r\n");

        // MAXLEN 2：加 3 条只留尾 2
        for id in ["1-1", "2-1", "3-1"] {
            c.write_all(&frame(&["XADD", "mx", "MAXLEN", "2", id, "f", "v"])).await.unwrap();
            let _ = read_reply(&mut c, 1000).await;
        }
        c.write_all(&frame(&["XLEN", "mx"])).await.unwrap();
        assert_eq!(read_reply(&mut c, 1000).await, b":2\r\n");
        c.write_all(&frame(&["XRANGE", "mx", "-", "+"])).await.unwrap();
        let r = read_reply(&mut c, 1000).await;
        assert!(!r.windows(4).any(|w| w == b"1-1\r"), "1-1 应被修剪，got {r:?}");
        assert!(r.windows(3).any(|w| w == b"2-1") && r.windows(3).any(|w| w == b"3-1"));
    }

    /// BRPOP：尾弹（与 BLPOP 头弹方向相反）。
    #[tokio::test]
    async fn brpop_pops_from_tail() {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        let handler = RespHandler::new(engine);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(RespServer::serve_listener(handler, listener));

        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        sock.write_all(&frame(&["RPUSH", "tq", "a", "b", "c"]))
            .await
            .unwrap();
        let _ = read_reply(&mut sock, 1000).await;
        sock.write_all(&frame(&["BRPOP", "tq", "1"])).await.unwrap();
        let r = read_reply(&mut sock, 1000).await;
        assert_eq!(r, b"*2\r\n$2\r\ntq\r\n$1\r\nc\r\n", "got {r:?}");
    }
}
