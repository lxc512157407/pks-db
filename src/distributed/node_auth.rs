//! 节点身份认证配置与认证器（P3：分布式节点间通信 SM9 签名）
//!
//! 为 `ReplicationTransport` / `NodeRpcClient` 提供可选的 SM9 签名认证层。
//!
//! ## 设计
//!
//! - `NodeAuthConfig`：启动时注入，包含本节点身份、集群 master_public、对端身份表
//! - `NodeAuthenticator`：发送/接收时调用，封装签名与验签
//! - `AuthenticatedTransport`：包装 `ReplicationTransport`，在 send/on_message 上追加签名验证
//!
//! ## 安全边界
//!
//! - 本模块只做"签名/验签 + 身份绑定"，不做"授权决策"（授权仍在 executor 层由 RBAC 处理）
//! - 私钥由外部 KMS/环境变量注入，本模块不接触明文私钥

use std::sync::Arc;

use parking_lot::RwLock;

use crate::auth::sm9_auth::Sm9Authenticator;
use crate::auth::sm9_node::{NodeIdentity, SignedNodeMessage};
use crate::distributed::types::NodeId;
use crate::error::PksResult;

// ──────────────────────────────────────────────────────────────────────────────
// NodeAuthConfig
// ──────────────────────────────────────────────────────────────────────────────

/// 节点认证配置（启动时构造，注入到 Transport / RPC 层）
pub struct NodeAuthConfig {
    /// 本节点身份
    pub local_identity: NodeIdentity,
    /// 集群 SM9 master_public（用于验签）
    pub master_public: sm9::MasterPublic,
    /// 已知对端节点身份映射（NodeId -> NodeIdentity）
    pub peer_identities: RwLock<std::collections::HashMap<NodeId, NodeIdentity>>,
    /// 消息有效期窗口（毫秒）
    pub replay_window_ms: u64,
}

impl NodeAuthConfig {
    /// 创建最小配置（仅本节点 + master_public，对端身份后续动态注册）
    pub fn new(
        local_identity: NodeIdentity,
        master_public: sm9::MasterPublic,
    ) -> Arc<Self> {
        Arc::new(Self {
            local_identity,
            master_public,
            peer_identities: RwLock::new(std::collections::HashMap::new()),
            replay_window_ms: 60_000,
        })
    }

    /// 注册对端节点身份
    pub fn with_peer(self: Arc<Self>, node_id: NodeId, identity: NodeIdentity) -> Arc<Self> {
        self.peer_identities.write().insert(node_id, identity);
        self
    }

    /// 设置重放窗口（毫秒）
    pub fn with_replay_window(self: Arc<Self>, window_ms: u64) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|arc| (*arc).clone());
        s.replay_window_ms = window_ms;
        Arc::new(s)
    }

    /// 根据 NodeId 查找对端身份
    pub fn peer_identity(&self, node_id: NodeId) -> Option<NodeIdentity> {
        self.peer_identities.read().get(&node_id).cloned()
    }
}

// ──────────────────────────────────────────────────────────────────────────────
// NodeAuthenticator
// ──────────────────────────────────────────────────────────────────────────────

/// 节点认证器（发送/接收时调用）
pub struct NodeAuthenticator {
    config: Arc<NodeAuthConfig>,
    signer: Sm9Authenticator,
}

impl NodeAuthenticator {
    /// 基于配置创建认证器
    pub fn new(config: Arc<NodeAuthConfig>) -> Self {
        let signer = Sm9Authenticator::new(config.master_public.clone());
        Self { config, signer }
    }

    /// 发送方：对消息体签名（返回 `SignedNodeMessage`，调用方负责序列化到 transport）
    pub fn sign_message(&self, body: Vec<u8>, now_ms: u64) -> PksResult<SignedNodeMessage> {
        SignedNodeMessage::sign(
            self.config.local_identity.clone(),
            body,
            &self.signer,
            now_ms,
        )
    }

    /// 接收方：验签 + 校验发送方身份是否在允许列表中
    ///
    /// 返回 `Ok(remote_node_id)` 表示验签通过且对端身份可信。
    pub fn verify_message(&self, msg: &SignedNodeMessage) -> PksResult<NodeId> {
        msg.verify(&self.config.master_public, self.config.replay_window_ms)?;

        let peers = self.config.peer_identities.read();
        for (node_id, identity) in peers.iter() {
            if identity == &msg.from {
                return Ok(*node_id);
            }
        }

        Err(crate::error::PksError::PermissionDenied(format!(
            "未知节点身份: {:?}（不在 peer_identities 允许列表中）",
            msg.from
        )))
    }
}
