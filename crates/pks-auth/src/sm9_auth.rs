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

use pks_crypto::crypto::sm9::{EcPoint2, Sm9Signature};
use pks_common::error::{PksError, PksResult};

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
    let mut hasher = pks_crypto::crypto::sm3::Sm3Hash::new();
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
        // 🟠-2 修复（内存膨胀）：低频持续发送不同 nonce 时，旧实现仅靠
        // NONCE_CACHE_CAP 容量控制，过期条目永驻、长期运行逼近上限。此处插入前
        // 顺手清扫超出时间窗口（2 × max_skew）的过期条目——它们不可能再命中合法
        // 重放（时间戳校验会先拒），回收纯收益，无需等容量触顶。
        let now = now_secs();
        let expire_before = now.saturating_sub(self.max_skew_secs.saturating_mul(2));
        seen.retain(|_, t| *t >= expire_before);
        // 容量兜底：即便清扫后仍超上限（窗口内突发），按最旧淘汰
        if seen.len() >= NONCE_CACHE_CAP {
            prune_oldest(&mut seen);
        }
        seen.insert(nonce.to_string(), ts);
        Ok(())
    }
}

fn prune_oldest(seen: &mut HashMap<String, u64>) {
    if let Some((oldest_key, _)) = seen
        .iter()
        .min_by_key(|(_, ts)| **ts)
        .map(|(k, v)| (k.clone(), *v))
    {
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
    /// 配置加载已落地：[`Self::from_master_public_hex`]（未压缩点 129 字节的
    /// hex，含点在曲线上校验）——服务端启动从环境变量 `PKS_SM9_MASTER_PUBLIC`
    /// 读入并经本路径构造信任锚（pks-mcp http.rs 启动段接线）。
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
    ///
    /// 🔴-18.98 修复：不再接受调用方传入的 `roles`。客户端通过 `X-PKS-Roles` 头声明的
    /// 角色不可信（任何持有合法 SM9 签名的请求都可以声明 `super_admin`）。
    /// roles 必须由服务端目录表 `_pks_principals`  lookup 注入（P1 接入）。
    /// 当前返回空角色列表（fail-closed：无角色 = 无授权，除非目录表后续填充）。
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
    ) -> PksResult<Principal> {
        // 1. 时间戳窗口
        self.replay.check_timestamp(timestamp)?;
        // 2. SM9 验签（仅需 master_public + id + msg + sig）
        //    有意先于 nonce 登记：伪造签名的副本不会烧掉合法消息的 nonce——
        //    若先登记后验签，攻击者可用窃听到的 (nonce, timestamp) + 垃圾签名
        //    抢先占位，令随后同 nonce 的合法消息被误拒（烧 nonce DoS）。
        let ok = Sm9Signature::verify(&self.master_public, id.as_bytes(), canonical_req, sig);
        if !ok {
            return Err(PksError::PermissionDenied(format!(
                "SM9 签名验证失败 (id={id})"
            )));
        }
        // 3. nonce 防重放（验签通过后登记）
        self.replay.check_and_remember(nonce, timestamp)?;
        // 4. 从 id 解析 tenant（约定格式 `<local>@<org>@<tenant>`，可选）
        let tenant_id = parse_tenant_from_id(id);
        // 🔴-18.98 修复（plan31 2.1）：roles 从 UserRegistry 目录表 lookup
        // （__pks_users 系统表，epoch 懒重载）——客户端声明的 roles 永不可信。
        // 查无此用户 → 空角色列表（fail-closed：无角色 = 无授权，与原行为一致，
        // 签名有效仅证明密钥持有，不隐含任何权限）。
        let roles = crate::user_registry::global()
            .roles_of(id)
            .unwrap_or_default();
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

// ──────────────────────────────────────────────────────────────────────────────
// 配置加载 + HTTP 头解析（中间件 sm9_auth_middleware 消费）
// ──────────────────────────────────────────────────────────────────────────────

/// SM9 认证相关的 HTTP 头名称（全小写，hyper 头名大小写不敏感）。
pub const HEADER_SM9_TIMESTAMP: &str = "x-pks-timestamp";
pub const HEADER_SM9_NONCE: &str = "x-pks-nonce";
pub const HEADER_SM9_SIGNATURE: &str = "x-pks-signature";
pub const HEADER_SM9_ROLES: &str = "x-pks-roles";
/// 会话 ID 头（客户端首次认证后拿到，后续请求带上即复用会话，免去重复验签）。
pub const HEADER_SESSION_ID: &str = "x-pks-session";

impl Sm9Authenticator {
    /// 从 hex 编码的未压缩 master_public（258 hex = 129 字节）加载。
    ///
    /// 部署时把 KGC 导出的 master_public 以 hex 存入环境变量
    /// `PKS_SM9_MASTER_PUBLIC`，服务端启动用本方法构造信任锚。
    /// hex 非法 / 长度不对 / 点不在曲线上均报错。
    pub fn from_master_public_hex(hex: &str) -> PksResult<Self> {
        let bytes = hex_decode(hex)?;
        let mp = EcPoint2::from_uncompressed_bytes(&bytes)?;
        Ok(Self::new(mp))
    }
}

/// 轻量 hex 解码（仅偶数长度 + 合法字符）。
fn hex_decode(hex: &str) -> PksResult<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return Err(PksError::ValidationError("hex length must be even".into()));
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    for chunk in bytes.chunks(2) {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(c: u8) -> PksResult<u8> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(PksError::ValidationError(format!(
            "hex 含非法字符: {:?}",
            c as char
        ))),
    }
}

/// 判断 Authorization 头是否为 SM9 scheme（大小写不敏感）。
///
/// `SM9 id=...` → true；`Bearer ...` / 空 → false。
pub fn is_sm9_authorization(auth_header: &str) -> bool {
    auth_header
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("sm9 ")
}

/// 从 `Authorization: SM9 id=<identity>` 头解析出 identity。
///
/// 返回纯身份串（不含 `id=` 前缀）。scheme 不是 SM9 或缺 id 则报错。
pub fn parse_sm9_scheme(auth_header: &str) -> PksResult<String> {
    let h = auth_header.trim_start();
    let lower = h.to_ascii_lowercase();
    if !lower.starts_with("sm9 ") {
        return Err(PksError::ValidationError(
            "Authorization 头不是 SM9 scheme".into(),
        ));
    }
    let rest = h[4..].trim_start(); // 跳过 "sm9 "
    let id = rest
        .strip_prefix("id=")
        .ok_or_else(|| PksError::ValidationError("SM9 header missing id= field".into()))?;
    if id.is_empty() {
        return Err(PksError::ValidationError("SM9 identity id is empty".into()));
    }
    Ok(id.trim().to_string())
}

/// 从 HTTP 头解析出的 SM9 凭据（验签前的中间态）。
#[derive(Debug, Clone)]
pub struct Sm9Credential {
    /// 身份串（来自 `SM9 id=`）
    pub id: String,
    /// 时间戳（秒）
    pub timestamp: u64,
    /// nonce（防重放）
    pub nonce: String,
    /// SM9 签名（base64 解码后还原）
    pub signature: Sm9Signature,
    /// 客户端声明的角色（来自 `X-PKS-Roles`，逗号分隔；当前信任，P1 再接目录表强校验）
    pub roles: Vec<String>,
}

/// 集中构造 Sm9Credential（中间件入口）：把各 header 的字符串值解析、组装成凭据。
///
/// - `timestamp` / `nonce`：必需，缺失报错
/// - `signature_b64`：base64 编码的 Sm9Signature 字节（97 字节解码后）
/// - `roles_str`：可选，逗号分隔；缺失视为空角色列表
pub fn build_sm9_credential(
    id: &str,
    timestamp: Option<impl AsRef<str>>,
    nonce: Option<impl AsRef<str>>,
    signature_b64: impl AsRef<str>,
    roles_str: Option<impl AsRef<str>>,
) -> PksResult<Sm9Credential> {
    use base64::Engine;
    let ts_str = timestamp
        .as_ref()
        .ok_or_else(|| PksError::ValidationError("missing X-PKS-Timestamp header".into()))?;
    let timestamp: u64 = ts_str
        .as_ref()
        .trim()
        .parse()
        .map_err(|_| PksError::ValidationError("X-PKS-Timestamp is not a valid integer".into()))?;
    let nonce = nonce
        .as_ref()
        .ok_or_else(|| PksError::ValidationError("missing X-PKS-Nonce header".into()))?
        .as_ref()
        .trim()
        .to_string();
    if nonce.is_empty() {
        return Err(PksError::ValidationError("X-PKS-Nonce is empty".into()));
    }
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(signature_b64.as_ref().trim())
        .map_err(|e| PksError::ValidationError(format!("X-PKS-Signature base64 decode failed: {e}")))?;
    let signature = Sm9Signature::from_bytes(&sig_bytes)?;
    let roles = roles_str
        .as_ref()
        .map(|s| {
            s.as_ref()
                .split(',')
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(Sm9Credential {
        id: id.to_string(),
        timestamp,
        nonce,
        signature,
        roles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pks_crypto::crypto::sm9::Sm9MasterKey;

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
            .verify_request(
                id,
                &canonical,
                &sig,
                now_secs(),
                "nonce-1",
                PrincipalKind::Agent,
            )
            .expect("已验证 Principal");
        assert_eq!(principal.id, id);
        assert_eq!(principal.kind, PrincipalKind::Agent);
        assert_eq!(principal.tenant_id.as_deref(), Some("tenant1"));
        assert!(
            principal.roles.is_empty(),
            "🔴-18.98: verify_request 应返回空 roles"
        );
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
            .verify_request(id, &tampered, &sig, now_secs(), "n2", PrincipalKind::Agent)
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
            .verify_request(
                "impostor-id",
                &canonical,
                &sig,
                now_secs(),
                "n2",
                PrincipalKind::Agent,
            )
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
            .verify_request(id, &canonical, &sig, ts, "nonce-X", PrincipalKind::Agent)
            .expect("首次应通过");
        // 相同 nonce 重放 → 拒绝
        let err = authenticator
            .verify_request(id, &canonical, &sig, ts, "nonce-X", PrincipalKind::Agent)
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
            .verify_request(id, &canonical, &sig, stale, "n-old", PrincipalKind::Agent)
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

    /// 🟠-2 回归：超出 2×max_skew 窗口的过期 nonce 条目应被回收，
    /// 避免低频持续发送不同 nonce 导致内存无界增长。
    #[test]
    fn replay_window_prunes_expired_nonces() {
        let window = ReplayWindow::new(DEFAULT_REPLAY_WINDOW_SECS);
        let now = now_secs();
        // 插入一个"很久以前"的过期 nonce（超出 2× 窗口）
        let stale_ts = now.saturating_sub(DEFAULT_REPLAY_WINDOW_SECS * 3);
        window
            .check_and_remember("stale-nonce", stale_ts)
            .expect("首次插入应成功");
        assert!(window.seen.lock().unwrap().contains_key("stale-nonce"));
        // 插入一个当前 nonce —— 触发过期清扫
        window
            .check_and_remember("fresh-nonce", now)
            .expect("当前窗口内 nonce 应成功");
        let seen = window.seen.lock().unwrap();
        assert!(
            !seen.contains_key("stale-nonce"),
            "过期 nonce 应在后续插入时被回收"
        );
        assert!(seen.contains_key("fresh-nonce"));
    }

    // ── 配置加载 + 头解析测试 ──────────────────────────────────────────────

    #[test]
    fn from_master_public_hex_roundtrip() {
        let (master, _auth) = fixture();
        let hex = hex_encode(&master.master_public.to_uncompressed_bytes());
        // 129 字节 = 258 hex 字符
        assert_eq!(hex.len(), 258);
        let restored = Sm9Authenticator::from_master_public_hex(&hex).expect("hex 加载应成功");
        assert_eq!(restored.master_public(), master.master_public);
    }

    #[test]
    fn from_master_public_hex_rejects_garbage() {
        assert!(
            Sm9Authenticator::from_master_public_hex("xyz").is_err(),
            "奇数长度"
        );
        assert!(
            Sm9Authenticator::from_master_public_hex("00").is_err(),
            "长度不对"
        );
        assert!(
            Sm9Authenticator::from_master_public_hex(&"04".repeat(65)).is_err(),
            "非曲线点"
        );
    }

    #[test]
    fn is_sm9_scheme_detection() {
        assert!(is_sm9_authorization("SM9 id=agent@t1"));
        assert!(is_sm9_authorization("sm9 id=x"), "小写也应识别");
        assert!(is_sm9_authorization("  SM9 id=x"), "前导空格容忍");
        assert!(!is_sm9_authorization("Bearer abc"));
        assert!(!is_sm9_authorization(""));
    }

    #[test]
    fn parse_sm9_scheme_extracts_id() {
        assert_eq!(parse_sm9_scheme("SM9 id=agent@t1").unwrap(), "agent@t1");
        assert!(parse_sm9_scheme("Bearer x").is_err(), "非 SM9 scheme 拒绝");
        assert!(parse_sm9_scheme("SM9 foo=bar").is_err(), "缺 id= 拒绝");
        assert!(parse_sm9_scheme("SM9 id=").is_err(), "空 id 拒绝");
    }

    #[test]
    fn build_sm9_credential_roundtrip_and_errors() {
        let (master, _auth) = fixture();
        let id = "agent@t1";
        let user_key = master.generate_user_key(id.as_bytes()).unwrap();
        let canonical = canonical_request("POST", "/dsqp", 1000, "n1", b"body");
        let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();
        use base64::Engine;
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.to_bytes());

        // 正常路径
        let cred = build_sm9_credential(id, Some("1000"), Some("n1"), &sig_b64, Some("admin,user"))
            .expect("合法凭据应构造成功");
        assert_eq!(cred.id, id);
        assert_eq!(cred.timestamp, 1000);
        assert_eq!(cred.nonce, "n1");
        assert_eq!(cred.roles, vec!["admin".to_string(), "user".to_string()]);

        // 缺 timestamp
        let no_ts: Option<&str> = None;
        let no_roles: Option<&str> = None;
        assert!(build_sm9_credential(id, no_ts, Some("n1"), &sig_b64, no_roles).is_err());
        // 非法 timestamp
        assert!(build_sm9_credential(id, Some("abc"), Some("n1"), &sig_b64, no_roles).is_err());
        // 空 nonce
        assert!(build_sm9_credential(id, Some("1"), Some(""), &sig_b64, no_roles).is_err());
        // 非法 base64
        assert!(build_sm9_credential(id, Some("1"), Some("n"), "!!!notb64!!!", no_roles).is_err());
        // 签名字节长度错（应 97 字节）
        assert!(build_sm9_credential(id, Some("1"), Some("n"), "AA==", no_roles).is_err());
    }
}
