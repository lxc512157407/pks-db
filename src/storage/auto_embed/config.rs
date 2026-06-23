//! 嵌入配置模块
//!
//! 对应 DSQP 协议中的 `embedding_config` 操作。
//! 用户可通过 DSQP 语句配置自动嵌入策略。

use super::manager::AutoEmbedManager;
use super::provider::PassthroughProvider;

/// 嵌入配置
///
/// 对应 DSQP 协议中的 `embedding_config` 操作。
/// 用户可通过 DSQP 语句配置自动嵌入策略。
#[derive(Debug, Clone)]
pub struct EmbedConfig {
    /// 是否启用自动嵌入
    pub enabled: bool,
    /// Provider 类型：passthrough / dummy / remote
    pub provider_type: String,
    /// 向量维度
    pub dimension: usize,
    /// 需要自动嵌入的字段名列表
    pub target_fields: Vec<String>,
    /// 远程 API 端点（仅 remote provider）
    pub remote_endpoint: Option<String>,
}

/// 默认嵌入维度（DummyProvider）
const DEFAULT_EMBED_DIM: usize = 256;

/// 默认自动嵌入字段（常见文本字段名）
const DEFAULT_EMBED_FIELDS: &[&str] = &["$text", "content", "text", "body", "description", "title"];

impl Default for EmbedConfig {
    fn default() -> Self {
        // 开箱即用：默认启用 DummyProvider（纯 Rust 哈希嵌入，零依赖）
        //
        // 用户插入文本数据后自动生成向量，无需任何配置即可进行向量搜索。
        // 如需语义级嵌入，通过 DSQP `embedding_config` 命令切换到 RemoteProvider。
        EmbedConfig {
            enabled: true,
            provider_type: "dummy".to_string(),
            dimension: DEFAULT_EMBED_DIM,
            target_fields: DEFAULT_EMBED_FIELDS.iter().map(|s| s.to_string()).collect(),
            remote_endpoint: None,
        }
    }
}

impl EmbedConfig {
    /// 创建 Dummy 配置（测试用）
    pub fn dummy(dim: usize, fields: Vec<&str>) -> Self {
        EmbedConfig {
            enabled: true,
            provider_type: "dummy".to_string(),
            dimension: dim,
            target_fields: fields.iter().map(|s| s.to_string()).collect(),
            remote_endpoint: None,
        }
    }

    /// 创建 Remote 配置
    pub fn remote(dim: usize, endpoint: &str, fields: Vec<&str>) -> Self {
        EmbedConfig {
            enabled: true,
            provider_type: "remote".to_string(),
            dimension: dim,
            target_fields: fields.iter().map(|s| s.to_string()).collect(),
            remote_endpoint: Some(endpoint.to_string()),
        }
    }

    /// 根据配置创建 AutoEmbedManager
    ///
    /// 正确路由到对应的 Provider 实现：
    ///   - "dummy" → DummyProvider（哈希嵌入，零依赖）
    ///   - "passthrough" → PassthroughProvider（透传用户向量）
    ///   - "remote" → RemoteProvider（远程 API 调用）
    ///   - 未知类型 → PassthroughProvider + 警告日志
    pub fn create_manager(&self) -> AutoEmbedManager {
        if !self.enabled {
            return AutoEmbedManager::new();
        }
        match self.provider_type.as_str() {
            "dummy" => AutoEmbedManager::new_dummy(self.dimension),
            "passthrough" => {
                let mut mgr = AutoEmbedManager::new();
                mgr.set_provider(Box::new(PassthroughProvider));
                mgr
            }
            "remote" => {
                // 需要 remote_endpoint 才能创建 RemoteProvider
                if let Some(ref endpoint) = self.remote_endpoint {
                    let rc = super::provider::RemoteProviderConfig {
                        endpoint: endpoint.clone(),
                        api_key: String::new(),
                        model: String::new(),
                        dimension: self.dimension,
                        timeout_ms: 5000,
                    };
                    let mut mgr = AutoEmbedManager::new();
                    mgr.set_provider(Box::new(super::provider::RemoteProvider::new(rc)));
                    mgr
                } else {
                    // 缺少 endpoint → 回退 DummyProvider 并记录
                    eprintln!(
                        "WARNING: remote provider configured but no remote_endpoint set, \
                         falling back to dummy"
                    );
                    AutoEmbedManager::new_dummy(self.dimension)
                }
            }
            other => {
                // B129: 未知 provider_type 记录 warn（配置可能拼写错误），回退到 Passthrough
                tracing::warn!(
                    provider_type = other,
                    "B129: 未知的 provider_type '{}'，回退到 Passthrough（请检查配置是否拼写错误）",
                    other
                );
                let mut mgr = AutoEmbedManager::new();
                mgr.set_provider(Box::new(PassthroughProvider));
                mgr
            }
        }
    }
}
