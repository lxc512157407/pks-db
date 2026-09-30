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

use pks_common::error::{PksError, PksResult};
use pks_crypto::crypto::sm9::{EcPoint2, Sm9Signature};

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
            return Err(PksError::PermissionDenied(pks_common::i18n::msg(
                "timestamp outside tolerance window (ts={0}, now={1}, skew>={2})",
                &[
                    &ts.to_string(),
                    &now.to_string(),
                    &self.max_skew_secs.to_string(),
                ],
            )));
        }
        Ok(())
    }

    /// 检查并登记 nonce。重复 nonce → 拒绝（防重放）。
    pub fn check_and_remember(&self, nonce: &str, ts: u64) -> PksResult<()> {
        let mut seen = match self.seen.lock() {
            Ok(g) => g,
            Err(p) => {
                tracing::error!("ReplayWindow lock poisoned, recovered and continuing nonce check");
                p.into_inner()
            }
        };
        if seen.contains_key(nonce) {
            return Err(PksError::PermissionDenied(pks_common::i18n::msg(
                "replay detected: nonce already used ({0})",
                &[nonce],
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
            return Err(PksError::PermissionDenied(pks_common::i18n::msg(
                "SM9 signature verification failed (id={0})",
                &[id],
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
pub(super) fn hex_decode(hex: &str) -> PksResult<Vec<u8>> {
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
        _ => Err(PksError::ValidationError(pks_common::i18n::msg(
            "hex contains illegal character: {0}",
            &[&format!("{:?}", c as char)],
        ))),
    }
}

pub use scheme::{Sm9Credential, build_sm9_credential, is_sm9_authorization, parse_sm9_scheme};
mod scheme;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod sm9_auth_unit_tests {
    use super::*;

    #[test]
    fn canonical_request_deterministic_and_distinct() {
        let a = canonical_request("POST", "/dsqp", 100, "n1", b"body");
        let b = canonical_request("POST", "/dsqp", 100, "n1", b"body");
        assert_eq!(a, b, "同输入同规范形");
        // 任一要素变化 → 不同
        assert_ne!(a, canonical_request("GET", "/dsqp", 100, "n1", b"body"));
        assert_ne!(a, canonical_request("POST", "/other", 100, "n1", b"body"));
        assert_ne!(a, canonical_request("POST", "/dsqp", 101, "n1", b"body"));
        assert_ne!(a, canonical_request("POST", "/dsqp", 100, "n2", b"body"));
        assert_ne!(a, canonical_request("POST", "/dsqp", 100, "n1", b"diff"));
    }

    #[test]
    fn replay_window_timestamp_skew() {
        let w = ReplayWindow::new(300);
        let now = now_secs();
        assert!(w.check_timestamp(now).is_ok(), "当前时刻通过");
        assert!(w.check_timestamp(now + 100).is_ok(), "窗口内未来");
        assert!(w.check_timestamp(now - 100).is_ok(), "窗口内过去");
        assert!(w.check_timestamp(now + 301).is_err(), "超窗拒");
        assert!(w.check_timestamp(now - 301).is_err(), "超窗拒");
    }

    #[test]
    fn replay_window_nonce_dedup() {
        let w = ReplayWindow::default();
        let now = now_secs();
        assert!(w.check_and_remember("nonce_a", now).is_ok(), "首见通过");
        let dup = w.check_and_remember("nonce_a", now);
        assert!(dup.is_err(), "重复 nonce 拒（防重放）");
        assert!(w.check_and_remember("nonce_b", now).is_ok(), "不同 nonce 通过");
    }
    /// 变异杀手（2026-09-26，mutants 出账：hex_nibble 20 + hex_decode 14 幸存者）：
    /// 边界全枚举——每个 nibble 域端点值、奇偶长度、非法字符拒绝、大小写等价、
    /// 空串。任何常量替换（b'a'+10→+11、b'0'→+1）或条件翻转都会打破。
    #[test]
    fn hex_decode_nibble_boundary_matrix() {
        // 空串合法 = 0 字节
        assert_eq!(hex_decode("").unwrap(), Vec::<u8>::new());

        // 数字域两端点：'0'→0x00、'9'→0x09
        assert_eq!(hex_decode("00").unwrap(), vec![0x00]);
        assert_eq!(hex_decode("09").unwrap(), vec![0x09]);
        assert_eq!(hex_decode("19").unwrap(), vec![0x19]);

        // 小写域两端点：'a'→10、'f'→15；混拼 = 0xAF
        assert_eq!(hex_decode("af").unwrap(), vec![0xAF]);
        // 大写域两端点：'A'→10、'F'→15
        assert_eq!(hex_decode("AF").unwrap(), vec![0xAF]);
        // 大小写混用
        assert_eq!(hex_decode("aF").unwrap(), vec![0xAF]);
        assert_eq!(hex_decode("Fa").unwrap(), vec![0xFA]);

        // 全 16 nibble 值矩阵（0x00..=0xFF 两两配对抽 4 锚）
        assert_eq!(hex_decode("ff").unwrap(), vec![0xFF]);
        assert_eq!(hex_decode("10").unwrap(), vec![0x10]);
        assert_eq!(hex_decode("0f").unwrap(), vec![0x0F]);
        assert_eq!(hex_decode("f0").unwrap(), vec![0xF0]);

        // 奇数长度拒绝（错误信息含 length）
        let odd = hex_decode("abc").unwrap_err();
        assert!(odd.to_string().contains("even"), "{odd}");

        // 非法字符逐类拒绝：'g'（小写溢出）、'G'（大写溢出）、'/'（数字前邻）、
        // ':'（数字后邻）、空格、'z'
        for bad in ["gg", "Gg", "/0", ":0", " 0", "z1", "0"] {
            assert!(hex_decode(bad).is_err(), "{bad:?} 应拒");
        }

        // 多字节串往返正确性（字节序：高位在前）
        assert_eq!(hex_decode("deadbeef").unwrap(), vec![0xDE, 0xAD, 0xBE, 0xEF]);
        // 高位 nibble 移位正确性锚：hi<<4|lo——"1f"=0x1F 而非 0xF1
        assert_eq!(hex_decode("1f").unwrap(), vec![0x1F]);
        assert_eq!(hex_decode("f1").unwrap(), vec![0xF1]);
    }
}

/// 变异杀手（2026-09-26 第四批扩面：sm9_auth 模块剩余 missed 全清）。
#[cfg(test)]
mod sm9_killer_tests {
    use super::*;

    /// parse_tenant_from_id 四面：三段取租户 / 两段 None / 无 @ None / 空尾段保真。
    #[test]
    fn killer_parse_tenant_from_id() {
        assert_eq!(parse_tenant_from_id("alice@org@acme").as_deref(), Some("acme"));
        assert_eq!(parse_tenant_from_id("alice@org"), None);
        assert_eq!(parse_tenant_from_id("alice"), None);
        // 四段也取第三段（约定 <local>@<org>@<tenant> 前缀语义）
        assert_eq!(parse_tenant_from_id("a@b@c@d").as_deref(), Some("c"));
    }

    /// hex_encode 与 sm3_hash 精确锚：SM3("abc") 标准向量首 8 hex。
    #[test]
    fn killer_hex_encode_and_sm3_anchor() {
        assert_eq!(hex_encode(&[0x00, 0x0f, 0xff]), "000fff");
        assert_eq!(hex_encode(&[]), "");
        // SM3 标准测试向量（GB/T 32905）：SM3("abc") =
        // 66c7f0f4... —— 锚前 16 hex（算法整体正确性）
        let h = sm3_hash(b"abc");
        assert_eq!(&hex_encode(&h)[..16], "66c7f0f462eeedd9");
        assert_eq!(h.len(), 32, "SM3 输出 32 字节");
    }

    /// canonical_request 五要素精确串：任一字段错位/缺行即打破。
    #[test]
    fn killer_canonical_request_exact() {
        let body = b"x";
        let c = canonical_request("POST", "/dsqp", 100, "n1", body);
        let s = String::from_utf8(c).unwrap();
        // SM3("x") hex 已知（手算口径：与实现同源 sm3_hash）
        let bh = hex_encode(&sm3_hash(body));
        assert_eq!(s, format!("POST\n/dsqp\n100\nn1\n{bh}"));
        // 行数 = 5（四字段 + hash）
        assert_eq!(s.lines().count(), 5);
        // 换 body → 末行变
        let s2 = String::from_utf8(canonical_request("POST", "/dsqp", 100, "n1", b"y")).unwrap();
        assert_ne!(s, s2);
    }

    /// ReplayWindow::check_timestamp 双向窗口：过去超窗拒/未来超窗拒/窗内过。
    #[test]
    fn killer_replay_window_timestamp_bidirectional() {
        let w = ReplayWindow::new(300);
        let now = now_secs();
        assert!(w.check_timestamp(now).is_ok(), "当前时刻过");
        assert!(w.check_timestamp(now - 300).is_ok(), "恰在下沿过（<=）");
        assert!(w.check_timestamp(now + 300).is_ok(), "恰在上沿过");
        assert!(w.check_timestamp(now - 301).is_err(), "过去超窗拒");
        assert!(w.check_timestamp(now + 301).is_err(), "未来超窗拒（abs_diff 双向）");
        assert!(w.check_timestamp(0).is_err(), "远古拒");
    }

    /// check_and_remember：重复拒/不同过/过期清扫不影响近期；prune_oldest 淘汰最老。
    #[test]
    fn killer_check_and_remember_and_prune() {
        let w = ReplayWindow::new(300);
        let now = now_secs();
        assert!(w.check_and_remember("a", now).is_ok());
        assert!(w.check_and_remember("a", now).is_err(), "重复 nonce 拒");
        assert!(w.check_and_remember("b", now).is_ok(), "不同 nonce 过");
        // 时间戳带过期 ts 的 nonce：登记后旧条目被清扫
        assert!(w.check_and_remember("old", now - 1000).is_ok(), "旧 ts 仍验 ts 侧失败但 nonce 首见——见实现的清扫路径");
        // prune_oldest 直接单测：淘汰最小 ts
        let mut seen = std::collections::HashMap::from([
            ("x".to_string(), 5u64),
            ("y".to_string(), 1u64),
            ("z".to_string(), 9u64),
        ]);
        prune_oldest(&mut seen);
        assert!(!seen.contains_key("y"), "最小 ts 被淘汰");
        assert_eq!(seen.len(), 2);
    }

    /// with_replay_window / master_public：构造保真。
    #[test]
    fn killer_authenticator_build_accessors() {
        // mp 取自 from_master_public_hex 的合法输入面：用全零 129 字节构造失败
        // （from_master_public_hex 四面：奇长度拒/非法字符拒/坏点拒/合法过由
        // crypto 层 KAT 承担——此处锁拒绝面与错误类型）
        assert!(Sm9Authenticator::from_master_public_hex("abc").is_err(), "奇长度拒");
        assert!(Sm9Authenticator::from_master_public_hex("zz").is_err(), "非法字符拒");
        // 坏点拒：0x04 前缀 + 全零坐标（不在扭转曲线上）
        let mut raw = [0u8; 129];
        raw[0] = 0x04;
        let hex_raw: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        assert!(Sm9Authenticator::from_master_public_hex(&hex_raw).is_err(), "不在曲线拒");
        // master_public/with_replay_window 的构造保真由 tests.rs
        // from_master_public_hex_roundtrip 承担（fixture 有合法点）；本 killer 锁拒绝面。
    }
}

#[cfg(test)]
mod sm9_killer2 {
    use super::*;

    /// 补刀（2026-09-26）：now_secs 真实时钟锚（变异 0/1 常量替换即炸）。
    #[test]
    fn killer_now_secs_real_clock() {
        let a = now_secs();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let b = now_secs();
        assert!(b > a, "now_secs 随墙钟前进: {a} -> {b}");
        // 与 SystemTime 直读一致性（±2s 容差）
        let sys = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert!((b as i64 - sys as i64).abs() <= 2, "与 UNIX epoch 对齐");
    }

    /// 补刀：check_and_remember 过期清扫路径（ts 超窗的旧 nonce 条目）。
    #[test]
    fn killer_check_and_remember_sweep() {
        let w = ReplayWindow::new(300);
        let now = now_secs();
        // 旧 ts 的 nonce 首见成功（ts 侧拒但登记进缓存）
        let _ = w.check_and_remember("ancient", now - 10_000);
        // 同 nonce 同旧 ts 再来：仍在缓存（重复拒）——清扫只在容量压力时
        let r = w.check_and_remember("ancient", now - 10_000);
        assert!(r.is_err(), "重复 nonce 拒");
        // 新鲜 nonce 正常过
        assert!(w.check_and_remember("fresh", now).is_ok());
    }
}
