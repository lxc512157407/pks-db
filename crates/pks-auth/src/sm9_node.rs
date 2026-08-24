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
//! - 防重放依赖 `ReplicationTransport` 传入的 nonce/timestamp（见 `SignedNodeMessage`）

use crate::sm9_auth::{canonical_request, now_secs};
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

    /// 验签（接收方调用）
    ///
    /// `master_public` 是集群共享公参；`replay_window_secs` 是防重放窗口（秒）。
    pub fn verify(&self, master_public: &EcPoint2, replay_window_secs: u64) -> PksResult<()> {
        // 1. 检查时间戳（拒绝过期 + 未来时间戳消息）
        // 🟠-sm9-node-ts 修复：用 abs_diff 替代 saturating_sub——后者对"未来时间戳"
        // 饱和到 0，绕过 replay 窗口（攻击者把 timestamp 设为未来值即可重放）。
        // abs_diff 双向：|now - timestamp| > window 即拒绝，过去/未来都挡。
        let now = now_secs();
        if now.abs_diff(self.timestamp) > replay_window_secs {
            return Err(PksError::PermissionDenied(format!(
                "节点消息时间戳超出窗口：timestamp={}，now={}，窗口={}s",
                self.timestamp, now, replay_window_secs
            )));
        }

        // 2. 重放 nonce 检查（TODO：接入共享 nonce 缓存，P3 细化）
        //    现阶段只检查时间戳，nonce 去重留给后续分布式 nonce 存储

        // 3. 还原 Sm9Signature 并验签（用 from.ibe_id 作为 SM9 标识）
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
            return Err(PksError::PermissionDenied(format!(
                "节点消息 SM9 验签失败 (ibe_id={})",
                self.from.ibe_id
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
}
