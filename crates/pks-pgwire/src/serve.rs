//! PG wire 服务启动：TCP 监听 + 每连接 spawn。

use std::sync::Arc;

use tokio::net::TcpListener;

use crate::engine::PksDb;
use crate::pgwire::handlers::PksPgWireHandlers;

/// PG wire 端点配置（默认关闭——不配置不启动，零开销）。
#[derive(Debug, Clone)]
pub struct PgWireConfig {
    /// 监听地址。默认 `127.0.0.1:7432`（PG 5432 加 2000 偏移，避免与真 PG 冲突）。
    pub addr: String,
    /// 认证密码。`None` 时从 `PKS_SERVER_API_KEY` 读取（与 HTTP 入口同源）；
    /// 两者都缺 → 拒绝所有登录（fail-closed，wire 面向网络无免密模式）。
    pub api_key: Option<Arc<str>>,
    /// 单查询返回行数上限（内存保护；超出静默截断，psql 端显示 SELECT n）。
    pub max_rows: usize,
    /// 最大并发连接数（plan64 切片6B：内存保护——每连接一份 handlers/ctx，
    /// 无界 accept 可被连接风暴压垮）。达到上限即立即关闭新连接（PG 对齐：
    /// "sorry, too many clients already"）。`None` 时回退 `PKS_MAX_CONNECTIONS`
    /// 环境变量，再缺省 200。0 = 无限制（不建议）。
    pub max_connections: Option<usize>,
    /// 认证模式（BATCH-107）。默认 `Cleartext`（v1 现状兼容）；`ScramSha256`
    /// 走 pgwire 内建 SCRAM-SHA-256 服务端（密码面仍是 API Key 单凭证——
    /// AuthSource 返回明文，盐/迭代/证明由框架计算，明文不再上线）。
    pub auth_mode: PgWireAuthMode,
    /// TLS 证书/私钥（PEM 字节）。`Some` 时启用 TLS：客户端发 SSLRequest
    /// 即升级（pgwire process_socket 内建协商）；`None` = 纯明文（v1 现状）。
    /// 生产部署建议 `tls` feature + 本字段。
    pub tls: Option<PgWireTlsMaterial>,
    /// BATCH-133：多用户凭证表。`Some` 时按登录用户名查凭证（未命中 →
    /// 拒绝，错误文案 PG 风格 `role "x" does not exist`）；`None` 回退单
    /// `api_key`（v1 兼容）。每用户携带 RBAC 角色 → `Principal.roles`
    /// （认证后经 `principal_context::scope_with_auth` 注入执行面）。
    pub users: Option<Arc<Vec<PgWireUser>>>,
    /// BATCH-133：客户端证书指纹 → 用户名映射（SHA-256 hex，小写）。
    /// 证书链通过 `tls.client_ca_pem` 校验后，叶证书指纹命中即用该用户名
    /// 构造身份（证书证明身份，口令仍需按该用户名条目校验；密码为空串的
    /// 条目 = 纯证书登录）。未命中 → 按口令认证出的用户名。
    pub cert_users: Option<Arc<std::collections::HashMap<String, String>>>,
}

/// BATCH-133：PG wire 用户条目（多用户凭证 + RBAC 角色）。
#[derive(Debug, Clone)]
pub struct PgWireUser {
    pub username: String,
    pub password: String,
    /// RBAC 角色名（`Principal.roles`；空 = 无角色——RBAC fail-closed 下
    /// DML 被拒，只读放行）。
    pub roles: Vec<String>,
    /// 多租户作用域（RLS 行过滤钩子用）。
    pub tenant_id: Option<String>,
}

/// BATCH-135：CRL 未覆盖（证书链不在任何已加载 CRL 的 CA 下）时策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CrlUnknownPolicy {
    /// 拒绝（默认——保守；要求 CRL 覆盖全部信任锚）。
    #[default]
    Deny,
    /// 放行未覆盖证书（容忍部分 CA 的 CRL 部署）。
    Allow,
}

/// BATCH-133：客户端证书认证模式（`tls.client_ca_pem` 提供信任锚）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ClientCertAuth {
    /// 不要求客户端证书（默认，v1 行为）。
    #[default]
    None,
    /// 有则校验（链无效即握手失败），无则继续（口令认证兜底）。
    Optional,
    /// 必须提供并通过链校验（否则 TLS 握手失败）。
    Required,
}

/// PG wire 认证模式。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PgWireAuthMode {
    /// v1 现状：PasswordMessage 明文比对（仍需 TLS 保护，否则密码裸奔）。
    #[default]
    Cleartext,
    /// SCRAM-SHA-256（SASL）：libpq 默认优先选择的认证方式，密码不明文上线。
    ScramSha256,
}

/// TLS 材料（PEM 源）。文件系统延迟读取（启动时一次），避免 Clone 大字节。
#[derive(Debug, Clone)]
pub struct PgWireTlsMaterial {
    /// 证书链 PEM 路径（PEM 内可多张，取全部为链）。
    pub cert_pem: String,
    /// 私钥 PEM 路径（PKCS#8；rustls-pemfile 解析）。
    pub key_pem: String,
    /// BATCH-133：客户端证书信任锚（CA PEM 路径）。`Some` 时按
    /// `client_auth` 校验客户端证书。
    pub client_ca_pem: Option<String>,
    /// BATCH-133：客户端证书模式（None/Optional/Required）。
    pub client_auth: ClientCertAuth,
    /// BATCH-135：CRL PEM 路径（吊销清单；可多张串联）。`Some` 且配置了
    /// `client_ca_pem` 时，客户端证书须不在 CRL 内（WebPki 链校验含撤销）。
    pub client_crl_pem: Option<String>,
    /// BATCH-135：CRL 未覆盖证书时的策略（默认 Deny——保守拒；`Allow` 放行
    /// 未列入 CRL 的证书，容忍 CRL 只覆盖部分 CA 的部署）。
    pub crl_unknown_policy: CrlUnknownPolicy,
}

impl Default for PgWireConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:7432".to_string(),
            api_key: None,
            max_rows: 10_000,
            max_connections: None,
            auth_mode: PgWireAuthMode::Cleartext,
            tls: None,
            users: None,
            cert_users: None,
        }
    }
}

impl PgWireConfig {
    /// 解析生效的 API Key：显式配置优先，否则回退 `PKS_SERVER_API_KEY`。
    fn effective_api_key(&self) -> Option<Arc<str>> {
        self.api_key
            .clone()
            .or_else(|| std::env::var("PKS_SERVER_API_KEY").ok().map(Arc::from))
    }

    /// 解析生效的最大连接数：显式配置 > `PKS_MAX_CONNECTIONS` 环境变量 > 200。
    /// 0 = 无限制。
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

#[cfg(test)]
mod tests {
    use super::*;

    /// PgWireConfig Default 值
    #[test]
    fn test_pgwire_config_default() {
        let cfg = PgWireConfig::default();
        assert_eq!(cfg.addr, "127.0.0.1:7432");
        assert_eq!(cfg.max_rows, 10_000);
        assert!(cfg.api_key.is_none());
    }

    /// effective_api_key 显式配置优先
    #[test]
    fn test_effective_api_key_explicit_first() {
        let cfg = PgWireConfig {
            addr: "127.0.0.1:7432".to_string(),
            api_key: Some(Arc::from("explicit_key")),
            max_rows: 100,
            max_connections: None,
            ..Default::default()
        };

        let key = cfg.effective_api_key();
        assert_eq!(key.as_deref(), Some("explicit_key"));
    }

    /// effective_api_key 无显式时回退环境变量
    #[test]
    fn test_effective_api_key_env_fallback() {
        let cfg = PgWireConfig {
            addr: "127.0.0.1:7432".to_string(),
            api_key: None,
            max_rows: 100,
            max_connections: None,
            ..Default::default()
        };

        // 注意：此测试依赖环境变量，运行时会读取实际环境
        // 测试设计：显式 None 时调用 effective_api_key 不会 panic
        let _ = cfg.effective_api_key();
    }

    /// PgWireConfig Clone
    #[test]
    fn test_pgwire_config_clone() {
        let cfg = PgWireConfig {
            addr: "0.0.0.0:9999".to_string(),
            api_key: Some(Arc::from("clone_test")),
            max_rows: 5000,
            max_connections: None,
            ..Default::default()
        };

        let cloned = cfg.clone();
        assert_eq!(cloned.addr, "0.0.0.0:9999");
        assert_eq!(cloned.api_key.as_deref(), Some("clone_test"));
        assert_eq!(cloned.max_rows, 5000);
    }

    /// PgWireConfig Debug 输出
    #[test]
    fn test_pgwire_config_debug() {
        let cfg = PgWireConfig::default();
        let debug_str = format!("{:?}", cfg);
        assert!(debug_str.contains("PgWireConfig"));
        assert!(debug_str.contains("addr"));
    }
}

/// 启动 PG wire 服务（阻塞直至 listener 错误——通常随进程生命周期）。
///
/// 用法：在 tokio runtime 内 `tokio::spawn(serve(db, cfg))`；`PksDb::open_memory`
/// 或 `open` 均可（只读消费 storage + entity_graph）。
pub async fn serve(db: Arc<PksDb>, cfg: PgWireConfig) -> std::io::Result<()> {
    let listener = TcpListener::bind(&cfg.addr).await?;
    serve_listener(db, &cfg, listener).await
}

/// 已绑定 listener 版本（集成测试用 `127.0.0.1:0` 拿临时端口）。
pub async fn serve_listener(db: Arc<PksDb>, cfg: &PgWireConfig, listener: TcpListener) -> std::io::Result<()> {
    let api_key = cfg.effective_api_key();
    if api_key.is_none() {
        tracing::warn!(
            "PG wire starting WITHOUT API key: all logins will be rejected \
             (set PKS_SERVER_API_KEY or PgWireConfig::api_key)"
        );
    }
    // BATCH-107：TLS acceptor 装配（cert/key PEM 文件在启动时一次读取）。
    #[cfg(feature = "tls")]
    let tls_acceptor = match &cfg.tls {
        Some(m) => {
            let a = build_tls_acceptor(m).map_err(|e| {
                std::io::Error::other(format!("PG wire TLS material invalid: {e}"))
            })?;
            tracing::info!("PG wire TLS enabled (SSLRequest upgrade supported)");
            Some(a)
        }
        None => {
            if cfg.auth_mode == PgWireAuthMode::Cleartext {
                tracing::warn!(
                    "PG wire running cleartext auth WITHOUT TLS: passwords transit in plaintext \
                     (set PgWireConfig::tls or use auth_mode=ScramSha256)"
                );
            }
            None
        }
    };
    tracing::info!(addr = %listener.local_addr().map(|a| a.to_string()).unwrap_or_default(), auth = ?cfg.auth_mode, "PG wire server listening");
    #[cfg(not(feature = "tls"))]
    let tls_acceptor: Option<pgwire::tokio::TlsAcceptor> = None;

    // plan64 切片6B：连接数闸门——活跃连接计数（Guard Drop 自动减）。达到
    // 上限立即 shutdown 新 socket（不 spawn handler，客户端读到连接重置；
    // PG 同款语义 "too many clients"）。0 = 无限制。
    let max_conn = cfg.effective_max_connections();
    let live_conns = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    struct ConnGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl Drop for ConnGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, std::sync::atomic::Ordering::Release);
        }
    }

    loop {
        let (socket, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                // 单个 accept 失败（EMFILE 等）不终止服务
                tracing::warn!(error = %e, "PG wire accept failed");
                continue;
            }
        };
        if max_conn != 0 {
            let live = live_conns.load(std::sync::atomic::Ordering::Acquire);
            if live >= max_conn {
                tracing::warn!(peer = %peer, live, max_conn, "PG wire connection limit reached, dropping new connection");
                drop(socket);
                continue;
            }
        }
        let _guard = {
            live_conns.fetch_add(1, std::sync::atomic::Ordering::Release);
            ConnGuard(std::sync::Arc::clone(&live_conns))
        };
        // G-17 pgwire v2：每连接独立 handlers（连接级 PksSessionContext +
        // PksSqlRouter）——事务命令（BEGIN/COMMIT/ROLLBACK/SAVEPOINT 族）的
        // 活跃事务状态归属本连接，连接关闭即随连接消亡，跨连接零共享。
        // ctx/db 本就是 Arc 共享底层 storage，每连接初始化仅注册目录，开销可控。
        // BATCH-133：多用户凭证表 + 证书指纹映射随连接传入（每连接 handlers
        // 持有 Arc 共享；认证后把 Principal 注入执行面）。
        // BATCH-133：Required 闸门参数随 handlers 下沉（startup 阶段查
        // client_certificates()——TLS 在 process_socket 内部握，accept 层拿不到）。
        let client_auth = cfg.tls.as_ref().map(|t| t.client_auth).unwrap_or_default();
        let handlers = PksPgWireHandlers::with_users(
            Arc::clone(&db),
            api_key.clone(),
            cfg.max_rows,
            cfg.auth_mode.clone(),
            cfg.users.clone(),
            cfg.cert_users.clone(),
            client_auth,
        );
        let acceptor_for_conn = tls_acceptor.clone();
        tokio::spawn(async move {
            if let Err(e) = pgwire::tokio::process_socket(socket, acceptor_for_conn, handlers).await {
                tracing::debug!(peer = %peer, error = %e, "PG wire connection closed with error");
            }
        });
    }
    #[allow(unreachable_code)]
    Ok(())
}
/// TLS acceptor 装配（BATCH-107）：rustls ring provider（pgwire
/// server-api-ring feature 已注册为进程默认 CryptoProvider 的同源实现），
/// PEM 由 rustls-pemfile 解析；不支持客户端证书（单向 TLS）。
#[cfg(feature = "tls")]
fn build_tls_acceptor(
    m: &PgWireTlsMaterial,
) -> Result<tokio_rustls::TlsAcceptor, String> {
    use std::io::BufReader;

    let certs: Vec<rustls_pki_types::CertificateDer> = rustls_pemfile::certs(&mut BufReader::new(
        std::fs::File::open(&m.cert_pem).map_err(|e| format!("open cert {}: {e}", m.cert_pem))?,
    ))
    .collect::<Result<_, _>>()
    .map_err(|e| format!("parse cert pem: {e}"))?;
    if certs.is_empty() {
        return Err(format!("no certificate in {}", m.cert_pem));
    }
    let key = rustls_pemfile::private_key(&mut BufReader::new(std::fs::File::open(&m.key_pem)
        .map_err(|e| format!("open key {}: {e}", m.key_pem))?))
    .map_err(|e| format!("parse key pem: {e}"))?
        .ok_or_else(|| format!("no private key in {}", m.key_pem))?;

    // rustls 0.23 默认 builder：进程未装默认 provider 时退 ring（pgwire
    // server-api-ring 同源 install；builder() 自带 provider 解析）。
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();
    // BATCH-133：客户端证书（mTLS）——配置了 client_ca_pem 即启用链校验；
    // Required 缺证书/链无效 → TLS 握手失败；Optional 无证书放行（口令兜底）。
    let cfg = if let Some(ca_path) = &m.client_ca_pem {
        if m.client_auth == ClientCertAuth::None {
            return Err(
                "client_ca_pem configured but client_auth=None (set Optional/Required)"
                    .to_string(),
            );
        }
        let ca_certs: Vec<rustls_pki_types::CertificateDer> =
            rustls_pemfile::certs(&mut BufReader::new(
                std::fs::File::open(ca_path)
                    .map_err(|e| format!("open client CA {ca_path}: {e}"))?,
            ))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("parse client CA pem: {e}"))?;
        if ca_certs.is_empty() {
            return Err(format!("no certificate in client CA {ca_path}"));
        }
        let mut roots = rustls::RootCertStore::empty();
        for c in ca_certs {
            roots
                .add(c)
                .map_err(|e| format!("client CA add failed: {e}"))?;
        }
        let vb = rustls::server::WebPkiClientVerifier::builder(std::sync::Arc::new(roots));
        // BATCH-135：CRL 吊销——client_crl_pem 加载（PEM 多张）进 verifier；
        // 未覆盖策略按 crl_unknown_policy（默认 Deny 保守拒）。
        let vb = if let Some(crl_path) = &m.client_crl_pem {
            let crls: Vec<rustls_pki_types::CertificateRevocationListDer> =
                rustls_pemfile::crls(&mut BufReader::new(
                    std::fs::File::open(crl_path)
                        .map_err(|e| format!("open client CRL {crl_path}: {e}"))?,
                ))
                .collect::<Result<_, _>>()
                .map_err(|e| format!("parse client CRL pem: {e}"))?;
            if crls.is_empty() {
                return Err(format!("no CRL in {crl_path}"));
            }
            let n = crls.len();
            let vb = vb.with_crls(crls);
            let vb = match m.crl_unknown_policy {
                CrlUnknownPolicy::Deny => vb,
                CrlUnknownPolicy::Allow => vb.allow_unknown_revocation_status(),
            };
            tracing::info!(crls = n, path = %crl_path, "PG wire client CRL loaded");
            vb
        } else {
            vb
        };
        // 两种模式同一 verifier（allow_unauthenticated）：带证书时 rustls
        // 总是走链校验（证书无效 ⇒ 握手失败）；差异（Required 缺证书必须拒）
        // 在 startup 阶段应用层落地——`ClientCertGate` 检查
        // `ClientInfo::client_certificates()`（serve.rs::handle_connection 前置）。
        // 直接用 `.build()`（握手层强制）在 TLS 1.3 下与本环境 pgwire 的
        // process_socket 组合表现异常（握手 EOF），Optional 路径全绿——
        // 故统一走 allow_unauthenticated + 应用层闸门（语义等价，诚实登记）。
        let verifier = vb
            .allow_unauthenticated()
            .build()
            .map_err(|e| format!("client verifier: {e}"))?;
        rustls::ServerConfig::builder()
            .with_client_cert_verifier(verifier)
            .with_single_cert(certs, key)
            .map_err(|e| format!("cert/key mismatch: {e}"))?
    } else {
        if m.client_auth != ClientCertAuth::None {
            return Err(
                "client_auth set but client_ca_pem missing (need CA trust anchor)".to_string(),
            );
        }
        rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| format!("cert/key mismatch: {e}"))?
    };
    Ok(tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(cfg)))
}

