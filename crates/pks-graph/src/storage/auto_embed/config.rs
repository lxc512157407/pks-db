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
    ///
    /// 无 schema `embed: true` 字段时的兜底字段序；空清单回退
    /// [`DEFAULT_EMBED_FIELDS`] 默认序（消费方 `auto_embed_if_needed`，plan23 接线）。
    pub target_fields: Vec<String>,
    /// 远程 API 端点（仅 remote provider）
    pub remote_endpoint: Option<String>,
    /// 嵌入失败降级开关（best-effort 语义）
    ///
    /// `true`：嵌入失败时行照常落库、向量留空（仅批量导入路径消费，见
    /// pks-executor `utils.rs` 的 `best_effort` 分支）；`false`：嵌入失败即失败。
    /// 默认 `false`（保持既有失败语义）。
    pub best_effort: bool,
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
            best_effort: false,
        }
    }
}

impl EmbedConfig {
    /// 生效的兜底嵌入字段序：`target_fields` 为空时回退 [`DEFAULT_EMBED_FIELDS`]。
    ///
    /// 启动路径（`init_embed_manager`/`execute_auto_embed_config`）当前建空清单，
    /// 空清单 = 默认序，与 `auto_embed_if_needed` 原硬编码行为一致（plan23 接线）。
    pub fn effective_target_fields(&self) -> Vec<&str> {
        if self.target_fields.is_empty() {
            DEFAULT_EMBED_FIELDS.to_vec()
        } else {
            self.target_fields.iter().map(|s| s.as_str()).collect()
        }
    }

    /// 创建 Dummy 配置（测试用）
    pub fn dummy(dim: usize, fields: Vec<&str>) -> Self {
        EmbedConfig {
            enabled: true,
            provider_type: "dummy".to_string(),
            dimension: dim,
            target_fields: fields.iter().map(|s| s.to_string()).collect(),
            remote_endpoint: None,
            best_effort: false,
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
            best_effort: false,
        }
    }

    /// 根据配置创建 AutoEmbedManager
    ///
    /// 正确路由到对应的 Provider 实现：
    ///   - "dummy" → DummyProvider（哈希嵌入，零依赖）
    ///   - "passthrough" → PassthroughProvider（透传用户向量）
    ///   - "remote" → RemoteProvider（远程 API 调用）
    ///   - 未知类型 → 返回错误（B129: 不再静默回退）
    pub fn create_manager(&self) -> Result<AutoEmbedManager, String> {
        if !self.enabled {
            return Ok(AutoEmbedManager::new());
        }
        Ok(match self.provider_type.as_str() {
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
                        cache_capacity: 10_000,
                    };
                    let mut mgr = AutoEmbedManager::new();
                    mgr.set_provider(Box::new(super::provider::RemoteProvider::new(rc)));
                    mgr
                } else {
                    return Err(
                        "remote provider configured but remote_endpoint is missing; dummy fallback is disabled"
                            .to_string(),
                    );
                }
            }
            other => {
                // B129: 未知 provider_type 返回错误，不再静默回退
                return Err(format!(
                    "unknown provider_type '{}', supported: dummy / passthrough / remote",
                    other
                ));
            }
        })
    }
}
