//! MySQL wire 服务（二期）：真实认证 + SQL 执行接线。
//!
//! 执行链镜像 `pks-pgwire`（零新执行路径）——SELECT→DataFusion / DML→DSQP /
//! DDL→SqlCompatPlugin / 事务→per-connection router，见 [`crate::exec`]。
//!
//! 协议面：初始握手 v10 → `mysql_native_password` 认证（异插件客户端走
//! AuthSwitchRequest 降级）→ 文本协议命令循环（COM_QUERY/COM_PING/COM_QUIT/
//! COM_INIT_DB/COM_FIELD_LIST/COM_STATISTICS）。
//!
//! 修复（2026-10-07）：一期脚手架的 `discard_rest` 在握手后阻塞读到连接关闭——
//! 真实客户端（发完 HandshakeResponse 等 OK 包）与服务端（等更多字节）互相死等，
//! 从未被真客户端连通过。本期按协议完整解析握手响应并逐命令应答。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bytes::{BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::auth::{constant_time_eq, gen_salt, verify_caching_sha2_fast, verify_native_password};
use pks_engine::PksDb;
use crate::exec::{
    count_placeholders, execute as exec_execute, split_statements,
    ConnExec, ExecOutcome, PreparedStmt,
};
use crate::protocol::{
    auth_switch_request, column_definition, decode_packet, eof_packet, encode_packet,
    err_packet, ok_packet, param_definition_packet, parse_com,
    parse_handshake_response, prepare_ok_packet, put_lenenc_int, resultset_row,
    resultset_terminator, ColMeta, Com, AUTH_PLUGIN_NAME, CHARSET_UTF8, CLIENT_DEPRECATE_EOF,
    CLIENT_SSL, MAX_PAYLOAD, MYSQL_TYPE_VAR_STRING, SERVER_CAPABILITIES, SERVER_MORE_RESULTS_EXISTS,
    SERVER_STATUS_AUTOCOMMIT, SERVER_STATUS_IN_TRANS,
};

/// 线程 id 分配（握手包 thread id 字段 + COM_STATISTICS 的 Questions 计数）。
static THREAD_SEQ: AtomicU64 = AtomicU64::new(1);

/// 连接流抽象（BATCH-107）：明文 `TcpStream` 与 TLS `TlsStream<TcpStream>`
/// 共用认证 + 命令循环（两者都满足 AsyncRead + AsyncWrite + Unpin）。
pub(crate) trait MyWireStream: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> MyWireStream for T {}

/// TLS 证书/私钥 PEM 路径（BATCH-107，与 `PgWireTlsMaterial` 同构）。
#[derive(Debug, Clone)]
pub struct MyWireTlsMaterial {
    /// 证书链 PEM（可含多张，首张为叶证书）。
    pub cert_pem: String,
    /// 私钥 PEM（PKCS#8 / PKCS#1 / SEC1 均可）。
    pub key_pem: String,
}

/// MySQL wire 端点配置（对齐 PgWireConfig 语义：同一凭证面、fail-closed）。
#[derive(Debug, Clone)]
pub struct MyWireConfig {
    /// 监听地址。默认 `127.0.0.1:7306`（MySQL 3306 + 4000 偏移，7xxx 家族：
    /// pgwire 7432 / resp 7639，避免与真 MySQL 冲突）。
    pub addr: String,
    /// 认证密码（native_password 口令面）。`None` 时从 `PKS_SERVER_API_KEY`
    /// 读取（与 HTTP/pgwire 入口同源）；两者都缺 → 拒绝所有登录（fail-closed，
    /// wire 面向网络无免密模式——与 pgwire 同一安全模型）。
    pub api_key: Option<Arc<str>>,
    /// 单查询返回行数上限（内存保护；超出静默截断）。
    pub max_rows: usize,
    /// 最大并发连接数（plan64 切片6B，与 PgWireConfig 同语义）。None 时回退
    /// `PKS_MAX_CONNECTIONS`，再缺省 200；0 = 无限制。
    pub max_connections: Option<usize>,
    /// TLS 材料（BATCH-107）：Some 时 SSLRequest 升级为加密通道；需编译
    /// `tls` feature（关 feature 时配置即启动报错，不静默明文）。
    pub tls: Option<MyWireTlsMaterial>,
}

impl Default for MyWireConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:7306".to_string(),
            api_key: None,
            max_rows: 10_000,
            max_connections: None,
            tls: None,
        }
    }
}

impl MyWireConfig {
    fn effective_api_key(&self) -> Option<Arc<str>> {
        self.api_key
            .clone()
            .or_else(|| std::env::var("PKS_SERVER_API_KEY").ok().map(Arc::from))
    }

    fn effective_max_connections(&self) -> usize {
        self.max_connections
            .or_else(|| {
                std::env::var("PKS_MAX_CONNECTIONS")
                    .ok()
                    .and_then(|v| v.parse().ok())
            })
            .unwrap_or(200)
    }
}

/// 启动 MySQL wire 服务（阻塞直至 listener 错误——通常随进程生命周期）。
pub async fn serve(db: Arc<PksDb>, cfg: MyWireConfig) -> std::io::Result<()> {
    let listener = TcpListener::bind(&cfg.addr).await?;
    serve_listener(db, &cfg, listener).await
}

/// 已绑定 listener 版本（集成测试用 `127.0.0.1:0` 拿临时端口）。
pub async fn serve_listener(
    db: Arc<PksDb>,
    cfg: &MyWireConfig,
    listener: TcpListener,
) -> std::io::Result<()> {
    let api_key = cfg.effective_api_key();
    if api_key.is_none() {
        tracing::warn!(
            "MySQL wire starting WITHOUT API key: all logins will be rejected \
             (set PKS_SERVER_API_KEY or MyWireConfig::api_key)"
        );
    }
    tracing::info!(
        addr = %listener.local_addr().map(|a| a.to_string()).unwrap_or_default(),
        "MySQL wire server listening"
    );
    let max_rows = cfg.max_rows;
    // BATCH-107：TLS acceptor 在 listener 启动时装配一次（PEM 只解析一次，
    // 所有连接共享 Arc）。未配置 tls → None；配置了但 feature 关 → 启动即错。
    let tls_acceptor = build_tls_acceptor(cfg).map_err(std::io::Error::other)?;
    // plan64 切片6B：连接数闸门（与 pgwire 同款：Guard Drop 自动减，达上限
    // 立即关闭新连接；0 = 无限制）。
    let max_conn = cfg.effective_max_connections();
    let live_conns = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    struct ConnGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl Drop for ConnGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, std::sync::atomic::Ordering::Release);
        }
    }
    loop {
        let (sock, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "MySQL wire accept failed");
                continue;
            }
        };
        if max_conn != 0 {
            let live = live_conns.load(std::sync::atomic::Ordering::Acquire);
            if live >= max_conn {
                tracing::warn!(peer = %peer, live, max_conn, "MySQL wire connection limit reached, dropping new connection");
                drop(sock);
                continue;
            }
        }
        let _guard = {
            live_conns.fetch_add(1, std::sync::atomic::Ordering::Release);
            ConnGuard(std::sync::Arc::clone(&live_conns))
        };
        let api_key = api_key.clone();
        let db = Arc::clone(&db);
        let tls_acceptor = tls_acceptor.clone();
        tokio::spawn(async move {
            #[cfg(feature = "tls")]
            let res = match tls_acceptor {
                Some(a) => handle_conn_tls(sock, db, api_key, max_rows, a).await,
                None => handle_conn(sock, db, api_key, max_rows).await,
            };
            // 非 tls 构建：acceptor 恒 None（配置了 tls 已在启动期报错）。
            #[cfg(not(feature = "tls"))]
            let res = {
                let _ = tls_acceptor;
                handle_conn(sock, db, api_key, max_rows).await
            };
            if let Err(e) = res {
                tracing::debug!(peer = %peer, error = %e, "MySQL wire connection closed with error");
            }
        });
    }
}

/// feature off 时的占位 acceptor 类型：恒不构造（acceptor 恒 None），只为让
/// `handle_conn_inner` 的签名在两种 feature 组合下保持单一形态。
#[cfg(not(feature = "tls"))]
#[derive(Clone)]
struct TlsAcceptorPlaceholder;

/// acceptor 类型别名（tls feature 开 = tokio-rustls，关 = 占位）。
#[cfg(feature = "tls")]
type ConnTlsAcceptor = tokio_rustls::TlsAcceptor;
#[cfg(not(feature = "tls"))]
type ConnTlsAcceptor = TlsAcceptorPlaceholder;

/// TLS 材料装配（BATCH-107）。cfg.tls Some 且 tls feature 开 → acceptor；
/// Some 但 feature 关 → 启动即报错（fail-fast，不静默明文）。
fn build_tls_acceptor(cfg: &MyWireConfig) -> Result<Option<ConnTlsAcceptor>, String> {
    #[cfg(feature = "tls")]
    {
        let Some(m) = &cfg.tls else { return Ok(None); };
        use std::io::BufReader;
        let certs: Vec<rustls_pki_types::CertificateDer> = rustls_pemfile::certs(
            &mut BufReader::new(std::fs::File::open(&m.cert_pem).map_err(|e| {
                format!("open cert {}: {e}", m.cert_pem)
            })?),
        )
        .collect::<Result<_, _>>()
        .map_err(|e| format!("parse cert pem: {e}"))?;
        if certs.is_empty() {
            return Err(format!("no certificate in {}", m.cert_pem));
        }
        let key = rustls_pemfile::private_key(&mut BufReader::new(
            std::fs::File::open(&m.key_pem).map_err(|e| format!("open key {}: {e}", m.key_pem))?,
        ))
        .map_err(|e| format!("parse key pem: {e}"))?
        .ok_or_else(|| format!("no private key in {}", m.key_pem))?;
        rustls::crypto::ring::default_provider().install_default().ok();
        let cfg = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| format!("cert/key mismatch: {e}"))?;
        tracing::info!("MySQL wire TLS enabled (SSLRequest upgrade supported)");
        Ok(Some(tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(cfg))))
    }
    #[cfg(not(feature = "tls"))]
    {
        if cfg.tls.is_some() {
            return Err("tls configured but feature off: rebuild with --features pks-mywire/tls".into());
        }
        Ok(None)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 连接处理：握手 → 认证 → 命令循环
// ─────────────────────────────────────────────────────────────────────────────

async fn handle_conn(
    sock: TcpStream,
    db: Arc<PksDb>,
    api_key: Option<Arc<str>>,
    max_rows: usize,
) -> std::io::Result<()> {
    handle_conn_inner(sock, db, api_key, max_rows, None).await
}

/// BATCH-107 追加：TLS 版连接入口（serve 层配置 acceptor 后走这里）。
#[cfg(feature = "tls")]
async fn handle_conn_tls(
    sock: TcpStream,
    db: Arc<PksDb>,
    api_key: Option<Arc<str>>,
    max_rows: usize,
    acceptor: tokio_rustls::TlsAcceptor,
) -> std::io::Result<()> {
    handle_conn_inner(sock, db, api_key, max_rows, Some(acceptor)).await
}

async fn handle_conn_inner(
    mut sock: TcpStream,
    db: Arc<PksDb>,
    api_key: Option<Arc<str>>,
    max_rows: usize,
    tls_acceptor: Option<ConnTlsAcceptor>,
) -> std::io::Result<()> {
    let salt = gen_salt();
    let thread_id = THREAD_SEQ.fetch_add(1, Ordering::Relaxed);

    // ── 初始握手 v10（seq=0）。能力位按 TLS 配置动态宣告 CLIENT_SSL
    //    （BATCH-111：真实客户端升级前查服务端能力位，不宣告即拒绝 TLS）。
    let tls_enabled = tls_acceptor.is_some();
    let mut out = BytesMut::new();
    encode_packet(0, &build_initial_handshake(thread_id, &salt, tls_enabled), &mut out);
    sock.write_all(&out).await?;

    // ── 读 HandshakeResponse（真实客户端：发完即等 OK——一期脚手架在此
    //    discard_rest 死锁，本期完整解析）。
    //    BATCH-111：用**精确读**（header+payload read_exact，不做预读缓冲）——
    //    TLS 升级路径里 SSLRequest 与客户端 ClientHello 常同段到达，预读若把
    //    ClientHello 吞进 rbuf，acceptor 从 socket 只看到半条记录 → DecodeError。
    let Some((_, payload)) = read_packet_exact(&mut sock).await? else {
        return Ok(());
    };
    let seq: u8 = 1;

    // SSLRequest：32 字节能力前缀 + CLIENT_SSL。BATCH-107 追加 TLS；
    // BATCH-111 按真实驱动（mysql_async）纠正协议细节：
    // - 服务端**不回应答字节**（早期实现回裸 'S' 是 PG 语义误植，客户端
    //   TLS 栈会把 'S' 当 ServerHello 首字节 → InvalidContentType）；
    // - SSLRequest 与客户端 ClientHello 常同段到达，边界必须用精确读
    //   （read_packet_exact），预读缓冲会吞掉 ClientHello。
    // 握手完成后客户端在加密通道内重发完整 HandshakeResponse；未配置 →
    // 保持 v1 语义（ERR 1043，部署层终结提示）。
    if payload.len() == 32 {
        let caps = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        if caps & CLIENT_SSL != 0 {
            #[cfg(feature = "tls")]
            if let Some(acceptor) = &tls_acceptor {
                // MySQL 协议：SSLRequest **没有应答字节**——客户端发完 32 字节
                // 假 HandshakeResponse 后直接开始 TLS 握手（BATCH-111 实测
                // mysql_async：先写 SSLRequest 再 make_secure，不读 ack）。
                // 早期实现回裸 'S'（PG SSLRequest 语义误植）会被客户端 TLS
                // 栈当成 ServerHello 首字节 → InvalidContentType。
                let mut tls_sock = acceptor
                    .accept(sock)
                    .await
                    .map_err(|e| std::io::Error::other(format!("TLS handshake failed: {e}")))?;
                // 加密通道内重发的 HandshakeResponse 同样用精确读（边界处
                // 丢弃预读缓冲会把流水线客户端的后续命令吞掉）。
                let Some((hseq, payload)) = read_packet_exact(&mut tls_sock).await? else {
                    return Ok(());
                };
                return handle_auth_and_loop(
                    tls_sock, db, api_key, max_rows, salt, thread_id, payload, hseq, true,
                )
                .await;
            }
            // 未编译/未配置 TLS：保持 v1 语义（ERR 1043，部署层终结提示）。
            #[cfg(not(feature = "tls"))]
            let _ = &tls_acceptor;
            write_one(
                &mut sock,
                seq,
                &err_packet(
                    1043,
                    "08S01",
                    "TLS not supported by this endpoint (terminate TLS at deployment layer)",
                ),
            )
            .await?;
            return Ok(());
        }
    }

    // 明文路径：HandshakeResponse 已读（seq=1），直接进认证 + 命令循环。
    handle_auth_and_loop(sock, db, api_key, max_rows, salt, thread_id, payload, 1, false).await
}

/// 认证 + 命令循环（BATCH-107 从 `handle_conn_inner` 抽出）：明文与 TLS 两条
/// 入口共用。`payload` = 客户端 HandshakeResponse 原文；`seq` = 其包头序号
/// （明文 1；TLS 升级后客户端在加密通道内重发，序号 2）。`over_tls` = 当前
/// 通道已 TLS 升级（BATCH-127：caching_sha2 full path 变体的门控条件）。
#[allow(clippy::too_many_arguments)]
async fn handle_auth_and_loop<S: MyWireStream>(
    mut sock: S,
    db: Arc<PksDb>,
    api_key: Option<Arc<str>>,
    max_rows: usize,
    salt: [u8; 20],
    _thread_id: u64,
    payload: Vec<u8>,
    mut seq: u8,
    over_tls: bool,
) -> std::io::Result<()> {
    let mut rbuf = BytesMut::with_capacity(256);

    let resp = match parse_handshake_response(&payload) {
        Ok(r) => r,
        Err(e) => {
            write_one(&mut sock, seq.wrapping_add(1), &err_packet(1043, "08S01", &e)).await?;
            return Ok(());
        }
    };

    // ── 认证：插件协商（异插件 → AuthSwitchRequest 降到 native）+ 口令校验。
    //    fail-closed：未配置 API Key 拒绝所有登录（与 pgwire 同一安全模型）。
    //    caching_sha2_password：fast path（SCRAM proof）本地校验；客户端
    //    要求 full path（RSA/TLS 通道传明文）时 fail-closed 拒绝——不实现
    //    明文降级（mywire ② 一期边界，auth.rs 注记）。
    const PLUGIN_CACHING_SHA2: &str = "caching_sha2_password";
    let auth_reply = if resp.plugin.as_deref() == Some(AUTH_PLUGIN_NAME)
        || resp.plugin.as_deref() == Some(PLUGIN_CACHING_SHA2)
    {
        resp.auth_reply.clone()
    } else {
        write_one(&mut sock, seq.wrapping_add(1), &auth_switch_request(&salt)).await?;
        seq = seq.wrapping_add(2);
        let Some((_, reply)) = read_packet(&mut sock, &mut rbuf).await? else {
            return Ok(());
        };
        reply
    };
    let mut authed = api_key
        .as_ref()
        .map(|key| {
            if resp.plugin.as_deref() == Some(PLUGIN_CACHING_SHA2) {
                // 32 字节 = fast-auth proof；非 32 字节形态（full path 意图 /
                // 空口令边界）按 fast 校验式裁决（空串走空口令约定）
                verify_caching_sha2_fast(&salt, key.as_bytes(), &auth_reply)
            } else {
                verify_native_password(&salt, key.as_bytes(), &auth_reply)
            }
        })
        .unwrap_or(false);
    // BATCH-127：caching_sha2 full path 的 **TLS 通道变体**（用户拍板 2026-10-23
    // 「不留活茬」批）。fast 校验失败且通道已 TLS 时，按官方 full path 流程发
    // AuthMoreData(0x01 0x02) 请求明文口令——加密通道内传输等同 RSA-OAEP 通道
    // 的机密性（mysql 协议官方：TLS 下服务端可直接收明文）。NULL 结尾应答与
    // API Key 常量时间比对。非 TLS 通道维持 fail-closed（明文口令过明文线 =
    // 降级，不做）；RSA-OAEP 裸通道仍不做（需服务器私钥面）。
    if !authed
        && over_tls
        && resp.plugin.as_deref() == Some(PLUGIN_CACHING_SHA2)
        && api_key.is_some()
    {
        // AuthMoreData(0x01) + 0x02 = "perform full authentication"（协议原文）
        write_one(&mut sock, seq.wrapping_add(1), &[0x01, 0x02]).await?;
        seq = seq.wrapping_add(1);
        let Some((_, reply)) = read_packet(&mut sock, &mut rbuf).await? else {
            return Ok(());
        };
        // 应答 = NULL 结尾明文口令（协议规定）；剥尾部 NUL 后常量时间比对
        let presented = reply.strip_suffix(&[0u8]).unwrap_or(&reply);
        if let Some(key) = api_key.as_deref() {
            authed = constant_time_eq(presented, key.as_bytes());
        }
    }
    if !authed {
        let hint = if api_key.is_none() {
            "no API key configured on server (set PKS_SERVER_API_KEY)".to_string()
        } else {
            "using password: YES".to_string()
        };
        write_one(
            &mut sock,
            seq.wrapping_add(1),
            &err_packet(
                1045,
                "28000",
                &format!("Access denied for user '{}' ({hint})", resp.username),
            ),
        )
        .await?;
        return Ok(());
    }

    // ── 认证成功 OK
    let mut out = BytesMut::new();
    encode_packet(
        seq.wrapping_add(1),
        &ok_packet(0, 0, SERVER_STATUS_AUTOCOMMIT),
        &mut out,
    );
    sock.write_all(&out).await?;
    let client_deprecate_eof = resp.capabilities & CLIENT_DEPRECATE_EOF != 0;

    // ── 命令循环（每连接独立执行上下文：事务/临时表随连接生命周期）
    let mut exec = ConnExec::new(db);
    if let Some(d) = resp.database {
        exec.current_db = d;
    }
    // prepared statement 会话表（stmt-id → 语句状态；连接生命周期内有效）
    let mut stmts: std::collections::HashMap<u32, PreparedStmt> =
        std::collections::HashMap::new();
    let mut next_stmt_id: u32 = 1;

    loop {
        let Some((cmd_seq, body)) = read_packet(&mut sock, &mut rbuf).await? else {
            return Ok(());
        };
        match parse_com(&body) {
            Com::Query(sql) => {
                if !handle_query(
                    &mut sock,
                    &mut exec,
                    max_rows,
                    cmd_seq,
                    &sql,
                    client_deprecate_eof,
                    false,
                )
                .await?
                {
                    return Ok(());
                }
            }
            Com::StmtPrepare(sql) => {
                let stmts = &mut stmts;
                handle_stmt_prepare(
                    &mut sock,
                    &mut exec,
                    stmts,
                    &mut next_stmt_id,
                    max_rows,
                    cmd_seq,
                    &sql,
                    client_deprecate_eof,
                )
                .await?;
            }
            Com::StmtExecute(exec_body) => {
                let stmt_id = exec_body.stmt_id;
                // 参数需结合 stmt 已知 param_count 才能解（协议层无该上下文）
                let Some(stmt) = stmts.get(&stmt_id) else {
                    write_one(
                        &mut sock,
                        cmd_seq.wrapping_add(1),
                        &err_packet(1243, "HY000", "Unknown prepared statement handler given to mysqld_stmt_execute"),
                    )
                    .await?;
                    continue;
                };
                let pc = stmt.param_count;
                let ld = stmt.long_data.clone();
                let params: Vec<Option<crate::protocol::StmtParamValue>> =
                    match crate::protocol::parse_execute_params(&body, pc) {
                        Some(p) => p,
                        None => {
                            write_one(
                                &mut sock,
                                cmd_seq.wrapping_add(1),
                                &err_packet(1210, "HY000", "Incorrect arguments to mysqld_stmt_execute"),
                            )
                            .await?;
                            continue;
                        }
                    };
                let sql = stmts.get(&stmt_id).map(|s| s.sql.clone()).unwrap_or_default();
                // BATCH-107：真 prepared——AST 层占位符替换（类型保真 +
                // 不触碰字符串字面量；文本插值保留为 fallback 不再主路径）。
                let interpolated = match crate::exec::substitute_stmt_placeholders(&sql, &params, &ld) {
                    Ok(s) => s,
                    Err(e) => {
                        write_one(
                            &mut sock,
                            cmd_seq.wrapping_add(1),
                            &err_packet(1210, "HY000", &e),
                        )
                        .await?;
                        continue;
                    }
                };
                if !handle_query(
                    &mut sock,
                    &mut exec,
                    max_rows,
                    cmd_seq,
                    &interpolated,
                    client_deprecate_eof,
                    true,
                )
                .await?
                {
                    return Ok(());
                }
            }
            Com::StmtClose(id) => {
                stmts.remove(&id); // 官方语义：无应答
            }
            Com::StmtReset(id) => {
                if let Some(s) = stmts.get_mut(&id) {
                    s.long_data.clear();
                }
                write_one(
                    &mut sock,
                    cmd_seq.wrapping_add(1),
                    &ok_packet(0, 0, status_flags(&exec)),
                )
                .await?;
            }
            Com::StmtSendLongData { stmt_id, param_id, data } => {
                if let Some(s) = stmts.get_mut(&stmt_id) {
                    s.long_data.entry(param_id).or_default().extend_from_slice(&data);
                }
                // 官方语义：无应答
            }
            Com::Ping => {
                write_one(
                    &mut sock,
                    cmd_seq.wrapping_add(1),
                    &ok_packet(0, 0, status_flags(&exec)),
                )
                .await?;
            }
            Com::Quit => return Ok(()),
            Com::InitDb(name) => {
                exec.current_db = name;
                write_one(
                    &mut sock,
                    cmd_seq.wrapping_add(1),
                    &ok_packet(0, 0, status_flags(&exec)),
                )
                .await?;
            }
            Com::Statistics => {
                let stats = format!(
                    "Uptime: 0  Threads: 1  Questions: {}  Slow queries: 0  Opens: 0  \
                     Flush tables: 1  Open tables: 0  Queries per second avg: 0.000",
                    THREAD_SEQ.load(Ordering::Relaxed)
                );
                write_one(&mut sock, cmd_seq.wrapping_add(1), stats.as_bytes()).await?;
            }
            // COM_FIELD_LIST：mysql CLI 自动补全用——entity_graph 直出列名
            Com::FieldList => {
                let table = String::from_utf8_lossy(&body[1..])
                    .split('\0')
                    .next()
                    .unwrap_or("")
                    .to_string();
                let columns: Vec<ColMeta> = exec
                    .db()
                    .entity_graph_handle()
                    .get(&table)
                    .map(|e| {
                        e.fields
                            .iter()
                            .map(|f| ColMeta {
                                name: f.name.clone(),
                                col_type: MYSQL_TYPE_VAR_STRING,
                                charset: CHARSET_UTF8,
                                col_len: 1024,
                                flags: 0,
                                decimals: 0,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if columns.is_empty() {
                    write_one(
                        &mut sock,
                        cmd_seq.wrapping_add(1),
                        &err_packet(1146, "42S02", &format!("Table '{table}' doesn't exist")),
                    )
                    .await?;
                } else {
                    let mut pb = PacketBuf::new(cmd_seq);
                    for c in &columns {
                        pb.push(&column_definition(c));
                    }
                    pb.push(&eof_packet(status_flags(&exec)));
                    sock.write_all(&pb.buf).await?;
                }
            }
            Com::Unknown(c) => {
                write_one(
                    &mut sock,
                    cmd_seq.wrapping_add(1),
                    &err_packet(1047, "08S01", &format!("Unknown command {c}")),
                )
                .await?;
            }
        }
    }
}

/// COM_QUERY：多语句分割逐条执行；遇错即停但连接保留（MySQL 语义）。
/// 返回 false = 连接应关闭（当前恒 true，保留扩展点）。
async fn handle_query<S: MyWireStream>(
    sock: &mut S,
    exec: &mut ConnExec,
    max_rows: usize,
    cmd_seq: u8,
    sql: &str,
    client_deprecate_eof: bool,
    binary_rows: bool,
) -> std::io::Result<bool> {
    let stmts = split_statements(sql);
    let mut pb = PacketBuf::new(cmd_seq);
    if stmts.is_empty() {
        pb.push(&ok_packet(0, 0, status_flags(exec)));
        sock.write_all(&pb.buf).await?;
        return Ok(true);
    }
    for (i, stmt) in stmts.iter().enumerate() {
        let more = i + 1 < stmts.len();
        let status = status_flags(exec) | if more { SERVER_MORE_RESULTS_EXISTS } else { 0 };
        match exec_execute(exec, stmt, max_rows).await {
            Ok(ExecOutcome::ResultSet { columns, rows }) => {
                encode_resultset(
                    &mut pb,
                    &columns,
                    &rows,
                    status,
                    client_deprecate_eof,
                    binary_rows,
                );
            }
            Ok(ExecOutcome::Ok { affected, insert_id, .. }) => {
                pb.push(&ok_packet(affected, insert_id, status));
            }
            Err(e) => {
                pb.push(&err_packet(e.code, e.sqlstate, &e.msg));
                break; // 多语句遇错即停
            }
        }
    }
    sock.write_all(&pb.buf).await?;
    Ok(true)
}

/// COM_STMT_PREPARE：登记语句 → 应答 INTERMEDIATE 包 + 参数定义 N 条 +
/// （SELECT 时）列定义 N 条。列数/列元由 dry 路径求（v1 简化：仅对
/// SELECT 类解析投影名——执行成功路径的列元会与 prepare 应答一致由
/// 插值保真保证；非 SELECT 列数 0）。
#[allow(clippy::too_many_arguments)]
async fn handle_stmt_prepare<S: MyWireStream>(
    sock: &mut S,
    exec: &mut ConnExec,
    stmts: &mut std::collections::HashMap<u32, PreparedStmt>,
    next_stmt_id: &mut u32,
    _max_rows: usize,
    cmd_seq: u8,
    sql: &str,
    _client_deprecate_eof: bool,
) -> std::io::Result<()> {
    use crate::protocol::eof_packet;
    // 多语句 prepare 拒绝（官方语义：单语句）
    if split_statements(sql).len() > 1 {
        write_one(
            sock,
            cmd_seq.wrapping_add(1),
            &err_packet(1295, "HY000", "This command is not supported in the prepared statement protocol yet"),
        )
        .await?;
        return Ok(());
    }
    let param_count = count_placeholders(sql);
    // SELECT/SHOW/EXPLAIN 估列元：v1 按简单投影名解析（与 FieldList 同源
    // entity_graph 不可用——prepare 时表可能未建，执行才是真值面；这里
    // 给 0 列结果集头是错误做法——正确做法是 prepare 应答列数与执行一致。
    // 简化：对 SELECT 先用 simple_projection_names 粗取，执行侧以实际为准
    // （Connector 系客户端按 prepare 列数预读，executed 行包按实际列发——
    // 两者不一致时客户端报错，此为 v1 已知边界：DDL 后列变不自洽）。
    let col_names = crate::exec::simple_projection_names(sql).unwrap_or_default();
    // 列定义数必须与应答头 col_count 严格一致（客户端按头预读 N 条列定义，
    // 少发=永久等待挂死——`SELECT 1` 表达式投影拿不到名字时的实锤坑）：
    // 拿不到投影名的 SELECT 用 "?" 占位列定义兜底（Connector 按 name 取列，
    // 占位名不阻断读取；真列名在执行结果集里）。
    let col_count = if sql.trim_start().to_uppercase().starts_with("SELECT") {
        col_names.len().max(1)
    } else {
        0
    };
    let col_defs: Vec<&String> = if col_count > 0 && col_names.is_empty() {
        vec![&QUESTION_COL; col_count]
    } else {
        col_names.iter().collect()
    };
    let stmt_id = *next_stmt_id;
    *next_stmt_id += 1;
    stmts.insert(
        stmt_id,
        PreparedStmt {
            sql: sql.to_string(),
            param_count,
            long_data: std::collections::HashMap::new(),
        },
    );
    let mut pb = PacketBuf::new(cmd_seq);
    pb.push(&prepare_ok_packet(stmt_id, col_count as u16, param_count as u16));
    // 参数定义区（官方：param_count>0 时必带，EOF 终结；deprecate_eof=false
    // 老形态——与结果集同理全客户端兼容）
    if param_count > 0 {
        for _ in 0..param_count {
            pb.push(&param_definition_packet());
        }
        pb.push(&eof_packet(status_flags(exec)));
    }
    // 列定义区（SELECT 时；数量与头严格一致）
    if col_count > 0 {
        for name in &col_defs {
            if name.as_str() == "?" || name.is_empty() {
                pb.push(&param_definition_packet()); // "?" 列（binary charset 占位）
            } else {
                pb.push(&column_definition(&ColMeta::text(name.as_str())));
            }
        }
        pb.push(&eof_packet(status_flags(exec)));
    }
    sock.write_all(&pb.buf).await?;
    Ok(())
}

/// prepare 应答占位列名（`SELECT 1` 等表达式投影拿不到名字时的兜底）。
static QUESTION_COL: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| "?".to_string());

/// 结果集：列数 → N 列定义 → 终结包 → 行包 → 终结包。文本行取 `Cell.text`
/// （lenenc 字符串），二进制行整行交 [`crate::protocol::binary_resultset_row`]
/// （数值/时间列按声明类型定长编码，BATCH-121 类型保真）。
fn encode_resultset(
    pb: &mut PacketBuf,
    columns: &[ColMeta],
    rows: &[Vec<crate::exec::Cell>],
    status: u16,
    deprecate_eof: bool,
    binary_rows: bool,
) {
    let mut cnt = Vec::new();
    put_lenenc_int(columns.len() as u64, &mut cnt);
    pb.push(&cnt);
    for c in columns {
        pb.push(&column_definition(c));
    }
    pb.push(&resultset_terminator(deprecate_eof, status));
    for r in rows {
        if binary_rows {
            pb.push(&crate::protocol::binary_resultset_row(r));
        } else {
            pb.push(&resultset_row(
                &r.iter().map(|c| c.text.clone()).collect::<Vec<_>>(),
            ));
        }
    }
    pb.push(&resultset_terminator(deprecate_eof, status));
}

/// 逐包推进 seq 的应答缓冲（一次 write_all 落地整批，减少 syscall）。
struct PacketBuf {
    buf: BytesMut,
    seq: u8,
}

impl PacketBuf {
    fn new(cmd_seq: u8) -> Self {
        Self { buf: BytesMut::new(), seq: cmd_seq }
    }

    fn push(&mut self, payload: &[u8]) {
        self.seq = self.seq.wrapping_add(1);
        encode_packet(self.seq, payload, &mut self.buf);
    }
}

/// 事务/自动提交状态位（OK/EOF 包尾部）。
fn status_flags(exec: &ConnExec) -> u16 {
    SERVER_STATUS_AUTOCOMMIT
        | if exec.txn_active() { SERVER_STATUS_IN_TRANS } else { 0 }
}

/// 读一个完整报文（含 0xFFFFFF continuation 合并）；连接关闭 → None。
async fn read_packet<S: MyWireStream>(
    sock: &mut S,
    buf: &mut BytesMut,
) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let (seq, mut payload) = loop {
        if let Some(x) = decode_packet(buf) {
            break x;
        }
        let n = sock.read_buf(buf).await?;
        if n == 0 {
            return Ok(None);
        }
    };
    let mut full = payload.len() == MAX_PAYLOAD;
    while full {
        let (_next_seq, part) = loop {
            if let Some(x) = decode_packet(buf) {
                break x;
            }
            let n = sock.read_buf(buf).await?;
            if n == 0 {
                return Ok(None);
            }
        };
        payload.extend_from_slice(&part);
        full = part.len() == MAX_PAYLOAD;
    }
    Ok(Some((seq, payload)))
}

async fn write_one<S: MyWireStream>(sock: &mut S, seq: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut out = BytesMut::new();
    encode_packet(seq, payload, &mut out);
    sock.write_all(&out).await
}

/// 极简初始握手（Protocol::10），mysql_native_password。字段最小可解析集；
/// 完整能力协商/字符集细节二期补全（能力位已按真实客户端需要宣告）。
/// `tls_enabled`：叠加宣告 CLIENT_SSL（真实客户端升级前检查此位）。
fn build_initial_handshake(thread_id: u64, salt: &[u8; 20], tls_enabled: bool) -> Vec<u8> {
    let caps = crate::protocol::server_capabilities(tls_enabled);
    let mut p = Vec::with_capacity(72);
    p.push(0x0a); // Protocol::10
    p.extend_from_slice(b"8.0.36-PKS\0");
    p.extend_from_slice(&(thread_id as u32).to_le_bytes());
    p.extend_from_slice(&salt[0..8]); // auth-plugin-data-part-1
    p.push(0x00); // filler
    p.extend_from_slice(&(caps as u16).to_le_bytes()); // 能力低位
    p.push(45); // charset utf8mb4_general_ci
    p.extend_from_slice(&SERVER_STATUS_AUTOCOMMIT.to_le_bytes());
    p.extend_from_slice(&((caps >> 16) as u16).to_le_bytes()); // 能力高位
    p.push(21); // auth-plugin-data 长度（20 盐 + NUL）
    p.extend_from_slice(&[0x00; 10]); // reserved
    p.extend_from_slice(&salt[8..20]); // auth-plugin-data-part-2
    p.push(0x00);
    p.extend_from_slice(AUTH_PLUGIN_NAME.as_bytes());
    p.push(0x00);
    p
}

/// 精确读一个完整报文（边界场景用：握手首包/TLS 升级后的重发包）。
///
/// 与 `read_packet` 的区别：**不预读**——header 与 payload 各自 `read_exact`，
/// 调用方缓冲永远为空。TLS 升级紧随 SSLRequest 之后（真实客户端不等应答就发
/// ClientHello），预读会把 ClientHello 吞进用户态缓冲，`acceptor.accept` 从
/// socket 只看到半条 TLS 记录（BATCH-111 实测：DecodeError）。
async fn read_packet_exact<S: MyWireStream>(
    sock: &mut S,
) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut hdr = [0u8; 4];
    match sock.read_exact(&mut hdr).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let seq = hdr[3];
    let len = (hdr[0] as usize) | ((hdr[1] as usize) << 8) | ((hdr[2] as usize) << 16);
    let mut payload = vec![0u8; len];
    if len > 0 {
        sock.read_exact(&mut payload).await?;
    }
    // 0xFFFFFF continuation（>16MB 报文；握手面实际不可达，保持协议完整）
    let mut full = len == MAX_PAYLOAD;
    while full {
        sock.read_exact(&mut hdr).await?;
        let part_len = (hdr[0] as usize) | ((hdr[1] as usize) << 8) | ((hdr[2] as usize) << 16);
        let mut part = vec![0u8; part_len];
        if part_len > 0 {
            sock.read_exact(&mut part).await?;
        }
        payload.extend_from_slice(&part);
        full = part_len == MAX_PAYLOAD;
    }
    Ok(Some((seq, payload)))
}
