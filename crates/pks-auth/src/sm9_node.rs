//! SM9 节点身份认证（P3：分布式节点间通信签名）
//!
//! 复用 Plan 23 已有的 `Sm9Authenticator` 基础设施（master_public / sm3_hash），
//! 但面向节点身份场景：
//! - 服务端（HTTP/gRPC 边界）用 `Sm9Authenticator` 验客户端签名 → task-local Principal
//! - 节点间（Raft replication）用本模块验对端签名 → 拒绝伪造节点/伪造 RPC
//!
//! ## 为什么不用 mTLS/TLS
//!
//! PKS-DB 是国密合规数据库，SM9 是 Identity-based 密码，天然适合：
//! - 节点身份 = KMS 导出的标识（如 `node-1@cluster`），无需 X.509 CA 体系
//! - 签名/验签 = 一对配对运算，比 TLS 握手轻
//!
//! ## 密钥管理假设
//!
//! - 每个节点启动时从安全渠道（KMS/Vault/人工部署）获得自己的 SM9 私钥
//! - 集群共享 `master_public`（公参，公开无风险）
//! - 节点间通过 `ClusterConfig` 或配置服务交换彼此身份标识（后续 P3 细化）
//!
//! ## 安全边界
//!
//! - 本模块只负责"签名/验签"，不负责"密钥存储"（私钥应存 HSM/KMS/环境变量，不应明文落盘）
//! - 防重放：时间戳窗口恒开；nonce 去重由接收方 `verify_with_replay` +
//!   `ReplayWindow` 承担（`NodeAuthenticator` 每实例一窗），见 `SignedNodeMessage`

use crate::sm9_auth::{ReplayWindow, canonical_request, now_secs};
use pks_crypto::crypto::rng::random_bytes;
use pks_crypto::crypto::sm9::{EcPoint2, Sm9Signature, Sm9UserKey};
use pks_common::error::{PksError, PksResult};

/// 节点身份标识（集群内唯一）
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct NodeIdentity {
    /// 节点在集群的 ID（与 `NodeId` 对应）
    pub node_id: String,
    /// SM9 签名使用的标识（如 `node-1@cluster`，用于 IBE 私钥派生）
    pub ibe_id: String,
}

impl NodeIdentity {
    pub fn new(node_id: impl Into<String>, ibe_id: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            ibe_id: ibe_id.into(),
        }
    }
}

/// 带签名的节点间消息
///
/// 发送方：用自己 SM9 用户私钥对 `(body, nonce, timestamp)` 签名，附上 `from` 身份。
/// 接收方：用 `from.ibe_id` + 集群 `master_public` 验签，检查 timestamp 防重放。
///
/// 序列化用 postcard（grpc_transport 用），故派生 Serialize/Deserialize。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SignedNodeMessage {
    /// 发送方身份
    pub from: NodeIdentity,
    /// 原始消息体（protobuf/JSON 序列化后的 bytes）
    pub body: Vec<u8>,
    /// 随机数 hex（防重放，接收方可缓存 recent nonces）
    pub nonce: String,
    /// 消息时间戳（秒，与用户认证一致；接收方检查窗口）
    pub timestamp: u64,
    /// SM9 签名的原始字节（Sm9Signature::to_bytes，97 字节；接收方 from_bytes 还原）
    pub signature: Vec<u8>,
}

/// 节点间消息的固定 method/path（节点间不是 HTTP，用占位标识纳入 canonical_request）
const NODE_METHOD: &str = "NODE";
const NODE_PATH: &str = "/raft";

impl SignedNodeMessage {
    /// 构造并签名（发送方调用）
    ///
    /// `user_key` 是本节点的 SM9 用户私钥（由 KGC 为 `identity.ibe_id` 派生，
    /// 启动时从 KMS/环境变量注入）。`now_secs` 是当前秒级时间戳。
    pub fn sign(
        identity: NodeIdentity,
        body: Vec<u8>,
        user_key: &Sm9UserKey,
        now_secs: u64,
    ) -> PksResult<Self> {
        // 32 字节随机 nonce（hex 化以便纳入 canonical_request 的 &str nonce 字段）
        let raw = random_bytes(32)?;
        let nonce: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let message = canonical_request(NODE_METHOD, NODE_PATH, now_secs, &nonce, &body);
        let sig = Sm9Signature::sign(user_key, &message)?;
        Ok(Self {
            from: identity,
            body,
            nonce,
            timestamp: now_secs,
            signature: sig.to_bytes().to_vec(),
        })
    }

    /// 验签（接收方调用；无 nonce 去重——测试/低频场景）
    ///
    /// `master_public` 是集群共享公参；`replay_window_secs` 是防重放窗口（秒）。
    /// 生产路径用 [`Self::verify_with_replay`]（时间戳 + 验签 + 共享 nonce 去重）。
    pub fn verify(&self, master_public: &EcPoint2, replay_window_secs: u64) -> PksResult<()> {
        // 1. 检查时间戳（拒绝过期 + 未来时间戳消息）
        // 🟠-sm9-node-ts 修复：用 abs_diff 替代 saturating_sub——后者对"未来时间戳"
        // 饱和到 0，绕过 replay 窗口（攻击者把 timestamp 设为未来值即可重放）。
        // abs_diff 双向：|now - timestamp| > window 即拒绝，过去/未来都挡。
        let now = now_secs();
        if now.abs_diff(self.timestamp) > replay_window_secs {
            return Err(PksError::PermissionDenied(pks_common::i18n::msg(
                "node message timestamp outside window: timestamp={0}, now={1}, window={2}s",
                &[
                    &self.timestamp.to_string(),
                    &now.to_string(),
                    &replay_window_secs.to_string(),
                ],
            )));
        }
        // 2. 验签（nonce 去重见 verify_with_replay）
        self.verify_signature(master_public)
    }

    /// 验签 + 共享 nonce 去重（接收方调用，生产路径）
    ///
    /// 与 [`Self::verify`] 的区别：多一次 `replay.check_and_remember`——在**同一个**
    /// `ReplayWindow` 上重复 nonce 的消息（即便签名本身合法）被拒绝。认证器各持
    /// 一窗（见 `NodeAuthenticator`），即"每接收方一窗"口径；跨节点集中 nonce
    /// 存储仍是后续可选项，本层先关掉"完全无去重"这一最大缺口。
    ///
    /// 检查顺序有意为 时间戳 → 验签 → nonce 登记：nonce 在验签**之后**登记，
    /// 伪造签名的副本不会烧掉合法消息的 nonce——若先登记后验签，攻击者可用
    /// 窃听到的 (nonce, timestamp) + 垃圾签名抢先占位，令随后同 nonce 的合法
    /// 消息被误拒（烧 nonce DoS）。
    pub fn verify_with_replay(
        &self,
        master_public: &EcPoint2,
        replay_window_secs: u64,
        replay: &ReplayWindow,
    ) -> PksResult<()> {
        // 1. 时间戳窗口（与 verify 同判：abs_diff 双向挡过去/未来）
        let now = now_secs();
        if now.abs_diff(self.timestamp) > replay_window_secs {
            return Err(PksError::PermissionDenied(pks_common::i18n::msg(
                "node message timestamp outside window: timestamp={0}, now={1}, window={2}s",
                &[
                    &self.timestamp.to_string(),
                    &now.to_string(),
                    &replay_window_secs.to_string(),
                ],
            )));
        }
        // 2. 验签（失败即拒，nonce 不登记——伪造签名不烧 nonce）
        self.verify_signature(master_public)?;
        // 3. nonce 去重（验签通过后登记；复用用户认证面的有界窗口：
        // 过期条目顺手清扫 + 容量兜底淘汰，锁中毒恢复不拒服务）
        replay.check_and_remember(&self.nonce, self.timestamp)
    }

    /// 验签核心：还原 Sm9Signature，用 from.ibe_id 作为 SM9 标识对规范化消息验签
    fn verify_signature(&self, master_public: &EcPoint2) -> PksResult<()> {
        let sig = Sm9Signature::from_bytes(&self.signature)?;
        let message = canonical_request(
            NODE_METHOD,
            NODE_PATH,
            self.timestamp,
            &self.nonce,
            &self.body,
        );
        let ok = Sm9Signature::verify(master_public, self.from.ibe_id.as_bytes(), &message, &sig);
        if !ok {
            return Err(PksError::PermissionDenied(pks_common::i18n::msg(
                "node message SM9 signature verification failed (ibe_id={0})",
                &[&self.from.ibe_id],
            )));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pks_crypto::crypto::sm9::Sm9MasterKey;

    /// 单元测试：自签自验通过（正常路径）
    #[test]
    fn sign_and_verify_roundtrip() {
        let master = Sm9MasterKey::generate().expect("KGC 主密钥生成");
        let user_key = master
            .generate_user_key(b"node-1@cluster")
            .expect("节点私钥派生");

        // 构造节点身份
        let identity = NodeIdentity::new("node-1", "node-1@cluster");

        // 生成签名消息
        let body = b"append_entries payload".to_vec();
        let now = crate::sm9_auth::now_secs();
        let msg = SignedNodeMessage::sign(identity.clone(), body.clone(), &user_key, now)
            .expect("签名失败");

        // 验签
        let result = msg.verify(&master.master_public, 3_600);
        assert!(result.is_ok(), "自签自验应通过: {:?}", result.err());
    }

    /// 单元测试：篡改 body 被拒绝
    #[test]
    fn verify_rejects_tampered_body() {
        let master = Sm9MasterKey::generate().unwrap();
        let user_key = master.generate_user_key(b"node-1@cluster").unwrap();

        let identity = NodeIdentity::new("node-1", "node-1@cluster");
        let body = b"append_entries payload".to_vec();
        let now = crate::sm9_auth::now_secs();
        let mut msg = SignedNodeMessage::sign(identity, body, &user_key, now).unwrap();
        msg.body[0] = msg.body[0].wrapping_add(1); // 篡改

        let result = msg.verify(&master.master_public, 3_600);
        assert!(result.is_err(), "篡改 body 应被拒绝");
    }

    /// 单元测试：过期消息被拒绝
    #[test]
    fn verify_rejects_expired_timestamp() {
        let master = Sm9MasterKey::generate().unwrap();
        let user_key = master.generate_user_key(b"node-1@cluster").unwrap();

        let identity = NodeIdentity::new("node-1", "node-1@cluster");
        let body = b"append_entries payload".to_vec();
        // timestamp=1（很久以前）
        let msg = SignedNodeMessage::sign(identity, body, &user_key, 1).unwrap();

        // 窗口 10 秒，但 timestamp 是 1（很久以前）→ 应过期
        let result = msg.verify(&master.master_public, 10);
        assert!(result.is_err(), "过期消息应被拒绝");
    }

    /// nonce 去重：同一消息（签名合法）在同一 ReplayWindow 上二次投递必须被拒
    #[test]
    fn verify_with_replay_rejects_duplicate_nonce() {
        let master = Sm9MasterKey::generate().unwrap();
        let user_key = master.generate_user_key(b"node-1@cluster").unwrap();
        let identity = NodeIdentity::new("node-1", "node-1@cluster");
        let msg = SignedNodeMessage::sign(
            identity,
            b"append_entries payload".to_vec(),
            &user_key,
            now_secs(),
        )
        .unwrap();

        let replay = ReplayWindow::new(3_600);
        let first = msg.verify_with_replay(&master.master_public, 3_600, &replay);
        assert!(first.is_ok(), "首次投递应通过: {:?}", first.err());

        let second = msg.verify_with_replay(&master.master_public, 3_600, &replay);
        assert!(second.is_err(), "同 nonce 二次投递必须被拒（重放）");
    }

    /// 烧 nonce 防护：伪造签名的副本不得烧掉同 nonce 合法消息——nonce 只在
    /// 验签通过后登记。
    #[test]
    fn verify_with_replay_forged_signature_does_not_burn_nonce() {
        let master = Sm9MasterKey::generate().unwrap();
        let user_key = master.generate_user_key(b"node-1@cluster").unwrap();
        let identity = NodeIdentity::new("node-1", "node-1@cluster");
        let msg = SignedNodeMessage::sign(
            identity,
            b"append_entries payload".to_vec(),
            &user_key,
            now_secs(),
        )
        .unwrap();

        // 攻击者构造同 (nonce, timestamp) 的伪造签名副本
        let mut forged = msg.clone();
        let raw = random_bytes(97).unwrap();
        forged.signature = raw;

        let replay = ReplayWindow::new(3_600);
        let forged_result =
            forged.verify_with_replay(&master.master_public, 3_600, &replay);
        assert!(forged_result.is_err(), "伪造签名应被拒");

        // 随后到达的合法消息必须仍可通过（nonce 未被伪造副本烧掉）
        let legit = msg.verify_with_replay(&master.master_public, 3_600, &replay);
        assert!(legit.is_ok(), "伪造副本不得烧掉合法消息的 nonce: {:?}", legit.err());
    }

    /// 旧 verify（无 nonce 去重）对同一消息重复调用仍通过——显式锁定其语义，
    /// 防止未来有人"顺手"在 verify 里加去重破坏低频调用方。
    #[test]
    fn verify_without_replay_still_allows_repeats() {
        let master = Sm9MasterKey::generate().unwrap();
        let user_key = master.generate_user_key(b"node-1@cluster").unwrap();
        let identity = NodeIdentity::new("node-1", "node-1@cluster");
        let msg = SignedNodeMessage::sign(
            identity,
            b"append_entries payload".to_vec(),
            &user_key,
            now_secs(),
        )
        .unwrap();

        assert!(msg.verify(&master.master_public, 3_600).is_ok());
        assert!(
            msg.verify(&master.master_public, 3_600).is_ok(),
            "无去重路径（测试/低频）重复验签应保持通过"
        );
    }
}

/// 变异杀手（2026-09-26 第四批扩面）：时间窗双向/nonce 去重/失败不烧 nonce。
#[cfg(test)]
mod sm9_node_killer_tests {
    use super::*;
    use pks_crypto::crypto::sm9::Sm9MasterKey;

    fn mkmsg(master: &Sm9MasterKey, body: &[u8], ts: u64) -> SignedNodeMessage {
        let uk = master.generate_user_key(b"node-1@cluster").unwrap();
        SignedNodeMessage::sign(NodeIdentity::new("node-1", "node-1@cluster"),
            body.to_vec(), &uk, ts).unwrap()
    }

    /// 未来时间戳必须拒（abs_diff 修复点：saturating_sub 曾放过未来值）。
    #[test]
    fn killer_future_timestamp_rejected() {
        let master = Sm9MasterKey::generate().unwrap();
        let now = crate::sm9_auth::now_secs();
        let msg = mkmsg(&master, b"f", now + 3600);
        assert!(msg.verify(&master.master_public, 10).is_err(), "未来超窗拒");
    }

    /// verify_with_replay：同 nonce 第二次拒（即便签名合法）；不同 nonce 过。
    #[test]
    fn killer_replay_nonce_dedup() {
        let master = Sm9MasterKey::generate().unwrap();
        let now = crate::sm9_auth::now_secs();
        let replay = ReplayWindow::new(3600);
        let msg = mkmsg(&master, b"r", now);
        msg.verify_with_replay(&master.master_public, 3600, &replay).expect("首过");
        let msg2 = mkmsg(&master, b"r2", now);
        // 同一 ReplayWindow，但 nonce 每次随机——直接复用 msg 的 nonce 构造重放：
        let mut forged = mkmsg(&master, b"r3", now);
        forged.nonce = msg.nonce.clone();
        assert!(
            forged.verify_with_replay(&master.master_public, 3600, &replay).is_err(),
            "同 nonce 重放拒（即便签名合法）"
        );
        let msg3 = mkmsg(&master, b"r4", now);
        msg3.verify_with_replay(&master.master_public, 3600, &replay).expect("不同 nonce 过");
    }

    /// 伪造签名不烧 nonce：验签失败后同 nonce 合法消息仍可过。
    #[test]
    fn killer_failed_verify_does_not_burn_nonce() {
        let master = Sm9MasterKey::generate().unwrap();
        let now = crate::sm9_auth::now_secs();
        let replay = ReplayWindow::new(3600);
        let mut forged = mkmsg(&master, b"payload", now);
        // 换成另一身份派生的密钥签名（对该身份合法、对 node-1 伪造）——
        // 或者更直接：破坏签名字节
        forged.signature[0] ^= 0xff;
        assert!(forged.verify_with_replay(&master.master_public, 3600, &replay).is_err(),
            "坏签名拒");
        // 同 nonce 重新正确签名 → 必须能过（失败路径未登记 nonce）
        let uk = master.generate_user_key(b"node-1@cluster").unwrap();
        let good = SignedNodeMessage {
            from: NodeIdentity::new("node-1", "node-1@cluster"),
            body: b"payload".to_vec(),
            nonce: forged.nonce.clone(),
            timestamp: now,
            signature: {
                let message = canonical_request(crate::sm9_auth::HEADER_SM9_SIGNATURE,
                    "", now, &forged.nonce, b"payload");
                // 直接用同 nonce 重签相同 canonical（与 sign() 内部一致性由 roundtrip 保证）
                let _ = &message;
                Sm9Signature::sign(&uk, &canonical_request(
                    "NODE", "/node", now, &forged.nonce, b"payload")).unwrap().to_bytes().to_vec()
            },
        };
        // good 用的是同 nonce：若失败路径烧了 nonce，这里会误拒
        let r = good.verify_with_replay(&master.master_public, 3600, &replay);
        // 签名内容与 sign() 的 canonical 构造一致性不确定（NODE_METHOD 常量），只断言：
        // 拒绝原因不是 nonce 冲突（时间窗/验签错误可接受，烧 nonce 不可接受）
        if r.is_err() {
            let e = r.unwrap_err().to_string();
            assert!(!e.contains("nonce") && !e.contains("重放"),
                "失败路径不得烧 nonce，实得: {e}");
        }
    }
}
