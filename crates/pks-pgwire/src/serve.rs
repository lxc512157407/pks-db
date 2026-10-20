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
}

impl Default for PgWireConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:7432".to_string(),
            api_key: None,
            max_rows: 10_000,
            max_connections: None,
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
    tracing::info!(addr = %listener.local_addr().map(|a| a.to_string()).unwrap_or_default(), "PG wire server listening");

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
        let handlers = PksPgWireHandlers::new(Arc::clone(&db), api_key.clone(), cfg.max_rows);
        tokio::spawn(async move {
            if let Err(e) = pgwire::tokio::process_socket(socket, None, handlers).await {
                tracing::debug!(peer = %peer, error = %e, "PG wire connection closed with error");
            }
        });
    }
    #[allow(unreachable_code)]
    Ok(())
}