//! L0 身份认证 —— SM9 基于标识的密码（IBC）认证器
//!
//! 替换 [`crate::executor::dispatch_guard`] 里 `sm9_signature_verify`（自签自验）的
//! 错误用法：本模块验证**客户端**的签名，而非服务端自签自验。
//!
//! # SM9 IBC 为何是认证主角
//!
//! 公钥即身份字符串（如 `"agent-xyz@tenant1"`），服务端只需 KGC 主公钥即可验签
//! 任意身份——免证书、免 PKI、免公钥注册表、无需在线 KGC。这契合分布式 / AI Agent
//! / 多租户的多主体场景，且满足信创合规（GB/T 38635）。
//!
//! # 请求格式（机器主体）
//!
//! ```http
//! Authorization: SM9 id=agent-xyz@tenant1
//! X-PKS-Timestamp: 1765000000
//! X-PKS-Nonce: <random>
//! X-PKS-Signature: <base64 Sm9Signature over canonical_request>
//! ```
//!
//! 服务端流程：
//! 1. 校验时间戳在窗口内（防重放）
//! 2. 校验 nonce 未用过（防重放）
//! 3. `Sm9Signature::verify(master_public, id, canonical_request, sig)` 验签
//! 4. 构造已验证 `Principal` 返回
//!
//! # 安全约束
//!
//! `Sm9Authenticator` **只持有 master_public，不持有任何私钥**——服务端零密钥依赖，
//! 即使被攻破也无法伪造其他主体的签名。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::crypto::sm9::{EcPoint2, Sm9Signature};
use crate::error::{PksError, PksResult};

use super::{Principal, PrincipalKind};

/// 时间戳容差窗口（秒）。±5 分钟，防重放 + 兼容时钟偏差。
pub const DEFAULT_REPLAY_WINDOW_SECS: u64 = 300;
/// nonce 缓存上限（防内存膨胀）
const NONCE_CACHE_CAP: usize = 100_000;

/// 当前 Unix 时间戳（秒）
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// SM3 摘要（32 字节）
///
/// 对请求规范化与凭证哈希的统一哈希原语（国密替代 SHA-256）。
pub fn sm3_hash(data: &[u8]) -> [u8; 32] {
    let mut hasher = crate::crypto::sm3::Sm3Hash::new();
    hasher.update(data);
    hasher.finalize()
}

/// 构造规范化请求字符串（签名 / 验签的 message）
///
/// 格式：`METHOD \n PATH \n TIMESTAMP \n NONCE \n SM3(body)`
///
/// 设计：把会变的字段（body / 时间戳 / nonce）都纳入签名，篡改任一项即验签失败。
/// body 取 SM3 摘要而非原文，避免大请求体的签名运算开销，且天然固定长度。
pub fn canonical_request(
    method: &str,
    path: &str,
    timestamp: u64,
    nonce: &str,
    body: &[u8],
) -> Vec<u8> {
    let body_hash = sm3_hash(body);
    let body_hash_hex = hex_encode(&body_hash);
    format!("{method}\n{path}\n{timestamp}\n{nonce}\n{body_hash_hex}").into_bytes()
}

/// 防重放窗口：时间戳偏差检查 + nonce 去重缓存
#[derive(Debug)]
pub struct ReplayWindow {
    max_skew_secs: u64,
    /// 已见 nonce → 首见时间戳。FIFO 上限 NONCE_CACHE_CAP。
    seen: Mutex<HashMap<String, u64>>,
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new(DEFAULT_REPLAY_WINDOW_SECS)
    }
}

impl ReplayWindow {
    pub fn new(max_skew_secs: u64) -> Self {
        Self {
            max_skew_secs,
            seen: Mutex::new(HashMap::new()),
        }
    }

    /// 校验时间戳在窗口内
    pub fn check_timestamp(&self, ts: u64) -> PksResult<()> {
        let now = now_secs();
        if now.abs_diff(ts) > self.max_skew_secs {
            return Err(PksError::PermissionDenied(format!(
                "时间戳超出容差窗口 (ts={ts}, now={now}, skew>={})",
                self.max_skew_secs
            )));
        }
        Ok(())
    }

    /// 检查并登记 nonce。重复 nonce → 拒绝（防重放）。
    pub fn check_and_remember(&self, nonce: &str, ts: u64) -> PksResult<()> {
        let mut seen = match self.seen.lock() {
            Ok(g) => g,
            Err(p) => {
                tracing::error!("ReplayWindow 锁中毒，恢复并继续 nonce 检查");
                p.into_inner()
            }
        };
        if seen.contains_key(nonce) {
            return Err(PksError::PermissionDenied(format!(
                "重放检测：nonce 已被使用 ({nonce})"
            )));
        }
        // 简单容量控制：满则清最早条目（生产可换 LRU）
        if seen.len() >= NONCE_CACHE_CAP {
            prune_oldest(&mut seen);
        }
        seen.insert(nonce.to_string(), ts);
        Ok(())
    }
}

fn prune_oldest(seen: &mut HashMap<String, u64>) {
    if let Some((oldest_key, _)) = seen.iter().min_by_key(|(_, ts)| **ts).map(|(k, v)| (k.clone(), *v)) {
        seen.remove(&oldest_key);
    }
}

/// SM9 IBC 认证器（服务端，零密钥）
///
/// 只持有 KGC 主公钥。`verify_request` 验证客户端签名后返回已验证 Principal。
pub struct Sm9Authenticator {
    /// KGC 主公钥 P_pub ∈ G2（公开信任锚）
    master_public: EcPoint2,
    replay: ReplayWindow,
}

impl Sm9Authenticator {
    /// 从 KGC 主公钥构造（部署时分发，唯一带外信任锚）
    ///
    /// TODO(P0 集成)：补 `from_master_public_bytes(&[u8])` 从配置加载——
    /// 需要 Fp2 → EcPoint2 反序列化（国标点压缩/未压缩格式）。
    pub fn new(master_public: EcPoint2) -> Self {
        Self {
            master_public,
            replay: ReplayWindow::default(),
        }
    }

    /// 用自定义重放窗口构造（测试 / 高安全场景收紧窗口）
    pub fn with_replay_window(master_public: EcPoint2, replay: ReplayWindow) -> Self {
        Self {
            master_public,
            replay,
        }
    }

    /// 验证客户端 SM9 签名请求
    ///
    /// 参数：
    /// - `id`：身份字符串（SM9 公钥，如 `"agent-xyz@tenant1"`）
    /// - `canonical_req`：规范化请求字节（见 [`canonical_request`]）
    /// - `sig`：客户端 SM9 签名
    /// - `timestamp` / `nonce`：防重放字段
    /// - `kind`：主体类型（决定返回 Principal 的 kind）
    /// - `roles`：预置角色（来自系统目录表 `_pks_principals`，P1 接入）
    ///
    /// 返回已验证 `Principal`；任一检查失败 → `PksError::PermissionDenied`。
    pub fn verify_request(
        &self,
        id: &str,
        canonical_req: &[u8],
        sig: &Sm9Signature,
        timestamp: u64,
        nonce: &str,
        kind: PrincipalKind,
        roles: Vec<String>,
    ) -> PksResult<Principal> {
        // 1. 时间戳窗口
        self.replay.check_timestamp(timestamp)?;
        // 2. nonce 防重放
        self.replay.check_and_remember(nonce, timestamp)?;
        // 3. SM9 验签（仅需 master_public + id + msg + sig）
        let ok = Sm9Signature::verify(&self.master_public, id.as_bytes(), canonical_req, sig);
        if !ok {
            return Err(PksError::PermissionDenied(format!(
                "SM9 签名验证失败 (id={id})"
            )));
        }
        // 4. 从 id 解析 tenant（约定格式 `<local>@<org>@<tenant>`，可选）
        let tenant_id = parse_tenant_from_id(id);
        Ok(Principal {
            id: id.to_string(),
            kind,
            tenant_id,
            roles,
            enabled: true,
        })
    }

    /// 暴露 master_public（调试 / 配置校验）
    pub fn master_public(&self) -> EcPoint2 {
        self.master_public
    }
}

/// 从 SM9 身份串解析租户（约定 `<local>[@<org>][@<tenant>]`）
///
/// 无 `@` 分隔则返回 None（单租户场景）。约定而非强制——租户亦可来自目录表。
fn parse_tenant_from_id(id: &str) -> Option<String> {
    let parts: Vec<&str> = id.split('@').collect();
    if parts.len() >= 3 {
        Some(parts[2].to_string())
    } else {
        None
    }
}

/// 轻量 hex 编码（避免引入额外依赖）
fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::sm9::Sm9MasterKey;

    /// 生成 KGC 主密钥 + 为 id 派生用户私钥（模拟客户端 + 服务端信任锚分发）
    fn fixture() -> (Sm9MasterKey, Sm9Authenticator) {
        let master = Sm9MasterKey::generate().expect("KGC 主密钥生成");
        let authenticator = Sm9Authenticator::new(master.master_public);
        (master, authenticator)
    }

    #[test]
    fn sm9_valid_signature_passes() {
        let (master, authenticator) = fixture();
        let id = "agent-xyz@org1@tenant1";
        let user_key = master.generate_user_key(id.as_bytes()).expect("派生私钥");

        let body = br#"{"operation":"select","table":"messages"}"#;
        let canonical = canonical_request("POST", "/dsqp", now_secs(), "nonce-1", body);
        let sig = Sm9Signature::sign(&user_key, &canonical).expect("签名");

        let principal = authenticator
            .verify_request(id, &canonical, &sig, now_secs(), "nonce-1", PrincipalKind::Agent, vec!["agent_scoped".into()])
            .expect("已验证 Principal");
        assert_eq!(principal.id, id);
        assert_eq!(principal.kind, PrincipalKind::Agent);
        assert_eq!(principal.tenant_id.as_deref(), Some("tenant1"));
    }

    #[test]
    fn tampered_body_rejected() {
        let (master, authenticator) = fixture();
        let id = "agent-1";
        let user_key = master.generate_user_key(id.as_bytes()).unwrap();

        let canonical = canonical_request("POST", "/dsqp", now_secs(), "n1", b"body-A");
        let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();

        // 篡改 body → 规范化串变化 → 验签失败
        let tampered = canonical_request("POST", "/dsqp", now_secs(), "n1", b"body-B");
        let err = authenticator
            .verify_request(id, &tampered, &sig, now_secs(), "n2", PrincipalKind::Agent, vec![])
            .unwrap_err();
        assert!(matches!(err, PksError::PermissionDenied(_)));
    }

    #[test]
    fn wrong_id_rejected() {
        let (master, authenticator) = fixture();
        let user_key = master.generate_user_key(b"real-id").unwrap();
        let canonical = canonical_request("POST", "/dsqp", now_secs(), "n1", b"body");
        let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();

        // 冒用他人身份 → 验签失败（IBC：私钥与 id 绑定）
        let err = authenticator
            .verify_request("impostor-id", &canonical, &sig, now_secs(), "n2", PrincipalKind::Agent, vec![])
            .unwrap_err();
        assert!(matches!(err, PksError::PermissionDenied(_)));
    }

    #[test]
    fn replayed_nonce_rejected() {
        let (master, authenticator) = fixture();
        let id = "agent-replay";
        let user_key = master.generate_user_key(id.as_bytes()).unwrap();
        let ts = now_secs();
        let canonical = canonical_request("POST", "/dsqp", ts, "nonce-X", b"body");
        let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();

        // 首次通过
        authenticator
            .verify_request(id, &canonical, &sig, ts, "nonce-X", PrincipalKind::Agent, vec![])
            .expect("首次应通过");
        // 相同 nonce 重放 → 拒绝
        let err = authenticator
            .verify_request(id, &canonical, &sig, ts, "nonce-X", PrincipalKind::Agent, vec![])
            .unwrap_err();
        assert!(matches!(err, PksError::PermissionDenied(_)));
    }

    #[test]
    fn stale_timestamp_rejected() {
        let (master, authenticator) = fixture();
        let id = "agent-old";
        let user_key = master.generate_user_key(id.as_bytes()).unwrap();
        let stale = now_secs().saturating_sub(DEFAULT_REPLAY_WINDOW_SECS + 10);
        let canonical = canonical_request("POST", "/dsqp", stale, "n-old", b"body");
        let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();

        let err = authenticator
            .verify_request(id, &canonical, &sig, stale, "n-old", PrincipalKind::Agent, vec![])
            .unwrap_err();
        assert!(matches!(err, PksError::PermissionDenied(_)));
    }

    #[test]
    fn authenticator_holds_no_private_key() {
        // 服务端零密钥约束：authenticator 仅存 master_public（Copy 的公开 G2 点）
        let (master, authenticator) = fixture();
        let _pub_only = authenticator.master_public();
        // master 本身（含私钥）在本测试作用域结束后 Drop 自动清零（ZeroizeOnDrop）
        drop(master);
    }
}
