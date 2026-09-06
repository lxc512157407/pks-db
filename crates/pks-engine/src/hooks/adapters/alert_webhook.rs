use crate::error::{PksError, PksResult};
use crate::hooks::PksHook;

// ── 告警 webhook 钩子（on_access，plan31 3.2）───────────────────────────

/// 告警 webhook 配置。
///
/// - `url`：HTTP POST 目标（HTTPS 需 `remote-embed` feature，与 actuate webhook 同策略）。
/// - `threshold`：窗口内失败事件数达到即触发（≥1）。
/// - `window_secs`：滑动计数窗口。
/// - `cooldown_secs`：两次告警间最小间隔（防风暴；窗口内继续计数但不重发）。
#[derive(Debug, Clone)]
pub struct AlertWebhookConfig {
    pub url: String,
    pub threshold: u32,
    pub window_secs: u64,
    pub cooldown_secs: u64,
}

impl Default for AlertWebhookConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            threshold: 10,
            window_secs: 60,
            cooldown_secs: 300,
        }
    }
}

/// 告警事件（计数维度：auth_failed / rate_limited / denied 合并为 failure 一类；
/// success 不告警——访问记录语义是"凡到即记"，成功流量不是告警对象）。
#[derive(Debug, Clone, serde::Serialize)]
struct AlertEvent {
    /// 告警类型（固定 "access_failure"）
    alert_type: &'static str,
    /// 触发时刻（Unix 毫秒）
    triggered_at_ms: u64,
    /// 窗口内累计失败数
    failure_count: u32,
    /// 窗口长度（秒）
    window_secs: u64,
    /// 最近一次失败的请求路径（样本，帮助定位）
    last_path: String,
    /// 最近一次失败的主体标识（未验签，追溯口径与访问记录一致）
    last_agent: String,
}

/// 告警 webhook 钩子（plan31 3.2）：认证失败/限流/权限拒绝的窗口计数告警。
///
/// **插件范式**：只 override `on_access`（②认证前挂载点，凡到即记——三类失败
/// 事件在这里天然可观测），主路径零改动。不短路、不落库、不阻塞请求：
/// 计数是原子操作（纳秒级），HTTP 投递在独立后台线程（channel 队列满即丢——
/// 告警可丢不可阻塞业务）。
///
/// **防风暴**：cooldown_secs 内多次达到阈值只发一条（携带最新计数）。
/// **SSRF**：URL 复用 `net_guard::resolve_and_validate`（DNS 解析复检 + IP pinning），
/// 与 actuate webhook 同一防护面。
pub struct AlertWebhookHook {
    cfg: AlertWebhookConfig,
    /// 窗口内失败时间戳（Unix 毫秒）——滑动窗口实现：push 时弹出过期项。
    pub(crate) failures: std::sync::Mutex<Vec<u64>>,
    last_path: std::sync::Mutex<String>,
    last_agent: std::sync::Mutex<String>,
    last_alert_ms: std::sync::atomic::AtomicU64,
    /// 后台投递队列（容量 8——积压即丢，告警不追赶）。
    tx: std::sync::mpsc::SyncSender<AlertEvent>,
}

impl AlertWebhookHook {
    /// 创建并启动后台投递线程。URL 为空 = 安装但不触发（禁用态，便于热配）。
    pub fn new(cfg: AlertWebhookConfig) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        let url = cfg.url.clone();
        std::thread::Builder::new()
            .name("alert-webhook".into())
            .spawn(move || {
                for event in rx {
                    // 投递失败只记日志：告警系统自身故障不应反噬业务进程。
                    if let Err(e) = deliver_webhook(&url, &event) {
                        tracing::warn!(error = %e, "alert webhook delivery failed");
                    }
                }
            })
            .expect("alert webhook thread spawn");
        Self {
            cfg,
            failures: std::sync::Mutex::new(Vec::new()),
            last_path: std::sync::Mutex::new(String::new()),
            last_agent: std::sync::Mutex::new(String::new()),
            last_alert_ms: std::sync::atomic::AtomicU64::new(0),
            tx,
        }
    }

    pub(crate) fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    /// 记一次失败并判定是否触发告警（返回触发的累计数；0 = 未触发）。
    pub(crate) fn record_failure(&self, now_ms: u64) -> u32 {
        let window_ms = self.cfg.window_secs.saturating_mul(1000);
        let mut failures = self.failures.lock().unwrap();
        failures.push(now_ms);
        failures.retain(|t| now_ms.saturating_sub(*t) < window_ms);
        if failures.len() < self.cfg.threshold as usize {
            return 0;
        }
        // cooldown 判定在达到阈值之后：窗口内持续失败也不重发。
        let last = self
            .last_alert_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        if now_ms.saturating_sub(last) < self.cfg.cooldown_secs.saturating_mul(1000) {
            return 0;
        }
        self.last_alert_ms
            .store(now_ms, std::sync::atomic::Ordering::Relaxed);
        failures.len() as u32
    }
}

// plan31 §3.2 交付记录承诺的单测（原记录"与 metrics 3 例一起等编译窗口"
// 未落账，2026-09-06 验证补齐）。只测计数/滑窗/禁用态纯逻辑，不碰网络。
#[cfg(test)]
mod alert_webhook_tests {
    use super::*;

    fn hook(url: &str, threshold: u32, window_secs: u64, cooldown_secs: u64) -> AlertWebhookHook {
        AlertWebhookHook::new(AlertWebhookConfig {
            url: url.to_string(),
            threshold,
            window_secs,
            cooldown_secs,
        })
    }

    // last_alert_ms 初始为 0：合成时间戳必须取真实 epoch 尺度（否则
    // now-0 < cooldown 会把首次触发也压掉——真实部署 now 为 epoch 毫秒，
    // 恒大于 cooldown，无此影响）。
    const BASE_MS: u64 = 1_700_000_000_000;

    #[test]
    fn threshold_triggers_and_cooldown_suppresses() {
        let h = hook("http://127.0.0.1:1/x", 3, 60, 300);
        // 前两次低于阈值不触发
        assert_eq!(h.record_failure(BASE_MS + 1_000), 0);
        assert_eq!(h.record_failure(BASE_MS + 2_000), 0);
        // 第三次达到阈值触发，返回窗口内累计数
        assert_eq!(h.record_failure(BASE_MS + 3_000), 3);
        // 冷却期内窗口内失败数仍达标也不重发（len=4 只计数不发）
        assert_eq!(h.record_failure(BASE_MS + 4_000), 0);
        assert_eq!(h.failures.lock().unwrap().len(), 4);
        // 冷却过后窗口已过期清空——需重新攒满阈值才再触发
        assert_eq!(h.record_failure(BASE_MS + 303_001), 0); // 窗口只剩 1 条
        assert_eq!(h.record_failure(BASE_MS + 303_002), 0); // 2 条
        assert_eq!(h.record_failure(BASE_MS + 303_003), 3); // 重新触发
    }

    #[test]
    fn sliding_window_evicts_expired() {
        let h = hook("http://127.0.0.1:1/x", 3, 60, 300);
        h.record_failure(BASE_MS + 1_000);
        h.record_failure(BASE_MS + 2_000);
        // 窗口 60s：now=62s 时 t=1s/2s 过期弹出，只剩本次 1 条，不达阈值
        assert_eq!(h.record_failure(BASE_MS + 62_000), 0);
        assert_eq!(h.failures.lock().unwrap().len(), 1);
        // 再补两条达到阈值
        h.record_failure(BASE_MS + 63_000);
        assert_eq!(h.record_failure(BASE_MS + 64_000), 3);
    }

    #[test]
    fn empty_url_is_disabled_noop() {
        // URL 空 = 禁用态：on_access 短路返回，不计数（投递线程吞队列残留）。
        let h = hook("", 1, 60, 300);
        let ctx = crate::hooks::AccessCtx {
            method: "POST".to_string(),
            path: "/dsqp".to_string(),
            agent_id: "test-agent".to_string(),
            ip: None,
            principal_id: None,
            credential: String::new(),
        };
        h.on_access(&ctx, crate::hooks::AccessResult::AuthFailed);
        assert!(h.failures.lock().unwrap().is_empty());
    }
}

/// HTTP POST 投递（阻塞，后台线程上下文）。HTTPS 需 remote-embed feature
/// （与 actuate webhook 同策略：默认构建只支持 http:// 目标）。
fn deliver_webhook(url: &str, event: &AlertEvent) -> PksResult<()> {
    use std::io::{Read, Write};
    if url.is_empty() {
        return Ok(()); // 禁用态：队列里的残留事件直接吞掉
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(PksError::ValidationError(format!(
            "invalid alert webhook URL: {}",
            url
        )));
    }
    #[cfg(not(feature = "remote-embed"))]
    if url.starts_with("https://") {
        return Err(PksError::Internal(
            "HTTPS alert webhook requires the remote-embed feature (reqwest)".into(),
        ));
    }
    #[cfg(feature = "remote-embed")]
    if url.starts_with("https://") {
        // 与 actuate webhook 同款：禁跟随重定向（堵 redirect SSRF）。
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| PksError::Internal(format!("alert webhook client: {}", e)))?;
        client
            .post(url)
            .json(event)
            .send()
            .map_err(|e| PksError::Internal(format!("alert webhook send: {}", e)))?;
        return Ok(());
    }
    // HTTP 分支：std TcpStream 直发（actuate webhook 同款手工请求，零依赖）。
    let safe_addrs = crate::net_guard::resolve_and_validate(url)?;
    let parsed = url
        .strip_prefix("http://")
        .and_then(|rest| {
            let (hostport, path) = rest.split_once('/')?;
            let (host, port) = match hostport.split_once(':') {
                Some((h, p)) => (h.to_string(), p.parse::<u16>().ok()?),
                None => (hostport.to_string(), 80),
            };
            Some((host, port, format!("/{}", path)))
        })
        .ok_or_else(|| PksError::ValidationError(format!("failed to parse URL: {}", url)))?;
    let (host, port, path) = parsed;
    let body = serde_json::to_string(event)
        .map_err(|e| PksError::JsonError(format!("alert payload serialization: {}", e)))?;
    let connect_target = safe_addrs
        .first()
        .map(|a| std::net::SocketAddr::new(a.ip(), port))
        .unwrap_or_else(|| {
            std::net::SocketAddr::new(
                host.parse()
                    .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                port,
            )
        });
    let mut stream =
        std::net::TcpStream::connect_timeout(&connect_target, std::time::Duration::from_secs(5))
            .map_err(|e| PksError::Internal(format!("alert webhook connect: {}", e)))?;
    stream
        .set_write_timeout(Some(std::time::Duration::from_secs(10)))
        .map_err(|e| PksError::Internal(format!("alert webhook timeout set: {}", e)))?;
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nUser-Agent: pks-db/alert\r\n\r\n{}",
        path,
        host,
        port,
        body.len(),
        body
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| PksError::Internal(format!("alert webhook write: {}", e)))?;
    let mut sink = String::new();
    let _ = stream.read_to_string(&mut sink); // 响应内容不关心，只要 drain 掉
    Ok(())
}

impl PksHook for AlertWebhookHook {
    fn name(&self) -> &'static str {
        "alert_webhook"
    }
    fn on_access(&self, ctx: &super::AccessCtx, result: super::AccessResult) {
        if self.cfg.url.is_empty() {
            return; // 禁用态短路
        }
        let is_failure = matches!(
            result,
            super::AccessResult::AuthFailed
                | super::AccessResult::RateLimited
                | super::AccessResult::Denied
        );
        if !is_failure {
            return;
        }
        *self.last_path.lock().unwrap() = ctx.path.clone();
        *self.last_agent.lock().unwrap() = ctx
            .principal_id
            .clone()
            .unwrap_or_else(|| ctx.agent_id.clone());
        let now = Self::now_ms();
        let count = self.record_failure(now);
        if count == 0 {
            return;
        }
        let event = AlertEvent {
            alert_type: "access_failure",
            triggered_at_ms: now,
            failure_count: count,
            window_secs: self.cfg.window_secs,
            last_path: self.last_path.lock().unwrap().clone(),
            last_agent: self.last_agent.lock().unwrap().clone(),
        };
        // 队列满即丢（try_send）：告警积压说明接收端故障，追赶无意义。
        let _ = self.tx.try_send(event);
    }
}
