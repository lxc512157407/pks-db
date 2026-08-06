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

use crate::auth::sm9_auth::{Sm9Authenticator, canonical_request, sm3_hash};
use crate::error::{PksError, PksResult};

/// 节点身份标识（集群内唯一）
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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
/// 发送方：用自己私钥对 `(body, nonce, timestamp)` 签名，附上 `from` 身份。
/// 接收方：用 `from.ibe_id` + `master_public` 验签，检查 nonce/timestamp 防重放。
#[derive(Debug, Clone)]
pub struct SignedNodeMessage {
    /// 发送方身份
    pub from: NodeIdentity,
    /// 原始消息体（protobuf/JSON 序列化后的 bytes）
    pub body: Vec<u8>,
    /// 随机数（防重放，接收方缓存 recent nonces）
    pub nonce: [u8; 32],
    /// 消息时间戳（毫秒，接收方检查窗口）
    pub timestamp_ms: u64,
    /// SM9 签名（对 canonical_request(nonce, timestamp, body) 签名）
    pub signature: Vec<u8>,
}

impl SignedNodeMessage {
    /// 构造并签名（发送方调用）
    ///
    /// `signer` 是发送方的 `Sm9Authenticator`（持有私钥）。
    pub fn sign(
        identity: NodeIdentity,
        body: Vec<u8>,
        signer: &Sm9Authenticator,
        now_ms: u64,
    ) -> PksResult<Self> {
        let nonce = rand::random::<[u8; 32]>();
        let message = canonical_request(&nonce, &now_ms.to_le_bytes(), &body);
        let signature = signer.sign_client_request(&message)?;
        Ok(Self {
            from: identity,
            body,
            nonce,
            timestamp_ms: now_ms,
            signature,
        })
    }

    /// 验签（接收方调用）
    ///
    /// `master_public` 是集群共享公参；`replay_window` 是防重放窗口（毫秒）。
    pub fn verify(
        &self,
        master_public: &sm9::MasterPublic,
        replay_window_ms: u64,
    ) -> PksResult<()> {
        // 1. 检查时间戳（拒绝过期消息）
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        if now_ms.saturating_sub(self.timestamp_ms) > replay_window_ms {
            return Err(PksError::PermissionDenied(format!(
                "节点消息过期：timestamp={}，now={}，窗口={}ms",
                self.timestamp_ms, now_ms, replay_window_ms
            )));
        }

        // 2. 重放 nonce 检查（TODO：接入共享 nonce 缓存，P3 细化）
        // 现阶段只检查时间戳，nonce 去重留给后续分布式 nonce 存储

        // 3. 验签（用 from.ibe_id 作为 SM9 标识）
        let message = canonical_request(&self.nonce, &self.timestamp_ms.to_le_bytes(), &self.body);
        let authenticator = Sm9Authenticator::new(master_public.clone());
        authenticator.verify_request(&message, &self.signature, &self.from.ibe_id)?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 单元测试：自签自验通过（正常路径）
    #[test]
    fn sign_and_verify_roundtrip() {
        let (_master_public, _master_key) = sm9::sm9_setup();
        let authenticator = Sm9Authenticator::new(_master_public.clone());
        let node_id = _master_public.clone();

        // 构造节点身份
        let identity = NodeIdentity::new("node-1", "node-1@cluster");

        // 生成签名消息
        let body = b"append_entries payload".to_vec();
        let msg = SignedNodeMessage::sign(identity.clone(), body.clone(), &authenticator, 1000)
            .expect("签名失败");

        // 验签
        let result = msg.verify(&_master_public, 60_000);
        assert!(result.is_ok(), "自签自验应通过: {:?}", result.err());
    }

    /// 单元测试：篡改 body 被拒绝
    #[test]
    fn verify_rejects_tampered_body() {
        let (_master_public, _master_key) = sm9::sm9_setup();
        let authenticator = Sm9Authenticator::new(_master_public.clone());

        let identity = NodeIdentity::new("node-1", "node-1@cluster");
        let body = b"append_entries payload".to_vec();
        let mut msg = SignedNodeMessage::sign(identity, body, &authenticator, 1000).unwrap();
        msg.body[0] = msg.body[0].wrapping_add(1); // 篡改

        let result = msg.verify(&_master_public, 60_000);
        assert!(result.is_err(), "篡改 body 应被拒绝");
    }

    /// 单元测试：过期消息被拒绝
    #[test]
    fn verify_rejects_expired_timestamp() {
        let (_master_public, _master_key) = sm9::sm9_setup();
        let authenticator = Sm9Authenticator::new(_master_public.clone());

        let identity = NodeIdentity::new("node-1", "node-1@cluster");
        let body = b"append_entries payload".to_vec();
        let msg = SignedNodeMessage::sign(identity, body, &authenticator, 1000).unwrap();

        // 窗口 1 秒，但 timestamp 是 1000（很久以前）→ 应过期
        let result = msg.verify(&_master_public, 1_000);
        assert!(result.is_err(), "过期消息应被拒绝");
    }
}
