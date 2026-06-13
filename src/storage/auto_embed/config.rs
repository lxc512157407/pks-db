/// 嵌入配置模块
///
/// 对应 DSQP 协议中的 `embedding_config` 操作。
/// 用户可通过 DSQP 语句配置自动嵌入策略。

use super::manager::AutoEmbedManager;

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

impl Default for EmbedConfig {
    fn default() -> Self {
        EmbedConfig {
            enabled: false,
            provider_type: "passthrough".to_string(),
            dimension: 0,
            target_fields: Vec::new(),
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
    pub fn create_manager(&self) -> AutoEmbedManager {
        if !self.enabled {
            return AutoEmbedManager::new();
        }
        match self.provider_type.as_str() {
            "dummy" => AutoEmbedManager::new_dummy(self.dimension),
            _ => AutoEmbedManager::new(),
        }
    }
}
