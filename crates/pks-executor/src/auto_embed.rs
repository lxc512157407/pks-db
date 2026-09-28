//! Auto-Embed 模块 - 负责处理自动嵌入相关操作
//!
//! 职责：
//! 1. 配置嵌入提供者 → 更新全局 EMBED_CONFIG / EMBED_MANAGER
//! 2. 查询嵌入状态 → 读取全局 EMBED_CONFIG / EMBED_MANAGER
//! 3. 执行文本自动向量化 → 通过 EMBED_MANAGER.embed()

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::plugin::embedding::{EmbeddingPlugin, EmbeddingPluginConfig};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::auto_embed::{AutoEmbedManager, EmbedConfig, EmbedPreset};
use serde_json::json;
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

/// 尝试从 embedding_impl 插件创建 AutoEmbedManager。
///
/// 支持的 provider 名称：zhipu, openai, cohere, tongyi, volcengine, ollama
/// 返回 None 表示 provider 不是插件名，调用方应继续尝试 EmbedPreset 路径。
fn create_manager_from_plugin(
    provider: &str,
    api_key: Option<&str>,
    _dimension: usize,
    endpoint: Option<&str>,
) -> Option<PksResult<AutoEmbedManager>> {
    use crate::plugin::embedding_impl::{
        CohereEmbeddingPlugin, OllamaEmbeddingPlugin, OpenAIEmbeddingPlugin, TongyiEmbeddingPlugin,
        VolcEngineEmbeddingPlugin, ZhipuEmbeddingPlugin,
    };
    use crate::storage::auto_embed::PluginEmbeddingProvider;

    let mut cfg = EmbeddingPluginConfig {
        api_key: api_key.map(String::from),
        ..Default::default()
    };
    if let Some(ep) = endpoint {
        cfg.extra.insert("endpoint".to_string(), ep.to_string());
    }

    let plugin: Arc<dyn EmbeddingPlugin> = match provider {
        "zhipu" => {
            cfg.provider = "zhipu".into();
            cfg.text_model = Some("embedding-3".into());
            Arc::new(ZhipuEmbeddingPlugin::from_config(&cfg))
        }
        "openai" => {
            cfg.provider = "openai".into();
            cfg.text_model = Some("text-embedding-3-small".into());
            Arc::new(OpenAIEmbeddingPlugin::from_config(&cfg))
        }
        "cohere" => {
            cfg.provider = "cohere".into();
            cfg.text_model = Some("embed-english-v3.0".into());
            cfg.image_model = Some("embed-english-v3.0".into());
            Arc::new(CohereEmbeddingPlugin::from_config(&cfg))
        }
        "tongyi" | "通义" => {
            cfg.provider = "tongyi".into();
            cfg.text_model = Some("text-embedding-v3".into());
            cfg.image_model = Some("multimodal-embedding-v1".into());
            Arc::new(TongyiEmbeddingPlugin::from_config(&cfg))
        }
        "volcengine" | "volc" | "bytedance" | "字节" => {
            cfg.provider = "volcengine".into();
            cfg.text_model = Some("doubao-embedding".into());
            Arc::new(VolcEngineEmbeddingPlugin::from_config(&cfg))
        }
        "ollama" => {
            cfg.provider = "ollama".into();
            cfg.text_model = Some("nomic-embed-text".into());
            if !cfg.extra.contains_key("endpoint") {
                cfg.extra.insert(
                    "endpoint".into(),
                    "http://localhost:11434/api/embeddings".into(),
                );
            }
            Arc::new(OllamaEmbeddingPlugin::from_config(&cfg))
        }
        _ => return None,
    };

    let adapter = PluginEmbeddingProvider::new(plugin);
    let mut mgr = AutoEmbedManager::new();
    mgr.set_provider(Box::new(adapter));
    Some(Ok(mgr))
}

/// 从配置创建 AutoEmbedManager
fn create_manager_from_config(
    provider: &str,
    api_key: Option<&str>,
    dimension: usize,
    endpoint: Option<&str>,
) -> PksResult<AutoEmbedManager> {
    // 路径1：优先尝试 embedding_impl 插件（cohere/zhipu/openai/tongyi/volcengine/ollama）
    if let Some(result) = create_manager_from_plugin(provider, api_key, dimension, endpoint) {
        return result;
    }

    // 路径2：EmbedPreset 预设
    if let Ok(preset) = EmbedPreset::from_str(provider) {
        match preset {
            EmbedPreset::Dummy => {
                return Ok(AutoEmbedManager::new_dummy(dimension.max(256)));
            }
            EmbedPreset::Passthrough => {
                return Ok(AutoEmbedManager::new());
            }
            _ => {
                // 远程服务预设
                let mut config = preset.default_config().ok_or_else(|| {
                    crate::error::PksError::ConfigError(format!("preset {} does not support remote configuration", provider))
                })?;

                // 设置 API Key
                if let Some(key) = api_key {
                    config.api_key = key.to_string();
                } else if config.api_key.is_empty() && preset.is_remote() {
                    return Err(crate::error::PksError::ConfigError(format!(
                        "provider {} requires api_key",
                        provider
                    )));
                }

                // 覆盖维度
                if dimension > 0 {
                    config.dimension = dimension;
                }

                // 覆盖端点
                if let Some(ep) = endpoint {
                    config.endpoint = ep.to_string();
                }

                let mut mgr = AutoEmbedManager::new();
                mgr.set_provider(Box::new(crate::storage::auto_embed::RemoteProvider::new(
                    config,
                )));
                return Ok(mgr);
            }
        }
    }

    // 未知 provider，返回错误
    Err(crate::error::PksError::ConfigError(format!(
        "unknown provider: {}, supported values: dummy/passthrough/zhipu/tongyi/moonshot/baidu/ollama/localai/openai/cohere/volcengine",
        provider
    )))
}

impl DsqpExecutor {
    /// 配置 Auto-Embed 提供者
    ///
    /// 支持两种方式：
    /// 1. 预设名称：provider="zhipu", api_key="xxx"
    /// 2. 自定义配置：provider="custom", endpoint="xxx", api_key="xxx"
    pub fn execute_auto_embed_config(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let provider = req
            .data
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("dummy");

        let dimension = req
            .data
            .get("dimension")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;

        let api_key = req.data.get("api_key").and_then(|v| v.as_str());

        let endpoint = req
            .data
            .get("endpoint")
            .or_else(|| req.data.get("base_url"))
            .and_then(|v| v.as_str());

        // 创建 AutoEmbedManager
        let manager = create_manager_from_config(provider, api_key, dimension, endpoint)?;

        // 构建 EmbedConfig 用于状态记录
        let config = EmbedConfig {
            enabled: true,
            provider_type: provider.to_string(),
            dimension: manager.dimension(),
            target_fields: Vec::new(),
            remote_endpoint: endpoint.map(|s| s.to_string()),
            best_effort: false,
        };

        // 更新全局状态
        {
            let mut cfg = self.embed_config().write().map_err(|e| {
                crate::error::PksError::Internal(format!("failed to acquire embedding-config lock: {}", e))
            })?;
            *cfg = config;
        }
        {
            let mut mgr = self.embed_manager().write().map_err(|e| {
                crate::error::PksError::Internal(format!("failed to acquire embedding-manager lock: {}", e))
            })?;
            *mgr = manager;
        }

        let cfg = self
            .embed_config()
            .read()
            .map_err(|e| crate::error::PksError::Internal(format!("failed to acquire embedding-config lock: {}", e)))?;
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("status".into(), json!("configured")),
                ("provider".into(), json!(cfg.provider_type)),
                ("dimension".into(), json!(cfg.dimension)),
                ("enabled".into(), json!(cfg.enabled)),
            ])],
            total: Some(1),
            operation: "auto_embed_config".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 查询 Auto-Embed 状态
    pub fn execute_auto_embed_status(&self, _req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let cfg = self
            .embed_config()
            .read()
            .map_err(|e| crate::error::PksError::Internal(format!("failed to acquire embedding-config lock: {}", e)))?;
        let mgr = self.embed_manager().read().map_err(|e| {
            crate::error::PksError::Internal(format!("failed to acquire embedding-manager lock: {}", e))
        })?;

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("enabled".into(), json!(cfg.enabled)),
                ("provider".into(), json!(mgr.provider_name())),
                ("dimension".into(), json!(mgr.dimension())),
            ])],
            total: Some(1),
            operation: "auto_embed_status".into(),
            table: "auto_embed".into(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 执行文本嵌入
    pub fn execute_auto_embed(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req
            .data
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| crate::error::PksError::ValidationError("missing required field: text".into()))?;

        let mgr = self.embed_manager().read().map_err(|e| {
            crate::error::PksError::Internal(format!("failed to acquire embedding-manager lock: {}", e))
        })?;
        let embedding = mgr.embed(text)?;
        let provider_name = mgr.provider_name().to_string();
        let dim = mgr.dimension();

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("provider".into(), json!(provider_name)),
                ("vector".into(), json!(embedding)),
                ("length".into(), json!(dim)),
            ])],
            total: Some(1),
            operation: "auto_embed".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod plugin_routing_tests {
    use super::*;

    /// 六大 provider + 别名全部命中插件路径（返回 Some(Ok)）
    #[test]
    fn known_providers_route_to_plugin_path() {
        for provider in ["zhipu", "openai", "cohere", "tongyi", "通义", "volcengine", "volc", "bytedance", "字节", "ollama"] {
            let r = create_manager_from_plugin(provider, None, 8, None);
            assert!(r.is_some(), "{provider} 应命中插件路径");
            assert!(r.unwrap().is_ok(), "{provider} 构造 manager 应成功");
        }
    }

    /// 未知 provider 返回 None（调用方回落 EmbedPreset 路径）
    #[test]
    fn unknown_provider_returns_none_for_preset_fallback() {
        assert!(create_manager_from_plugin("dummy", None, 8, None).is_none());
        assert!(create_manager_from_plugin("no_such_vendor", Some("k"), 8, None).is_none());
        assert!(create_manager_from_plugin("", None, 8, None).is_none());
    }

    /// 带 api_key/endpoint 仍可构造
    #[test]
    fn plugin_path_accepts_key_and_endpoint() {
        let r = create_manager_from_plugin("openai", Some("sk-x"), 1536, Some("https://v.example"));
        assert!(r.is_some());
        assert!(r.unwrap().is_ok());
    }

    /// config 路径：dummy preset 构造（dimension 下限 256）
    #[test]
    fn config_path_dummy_preset() {
        let mgr = create_manager_from_config("dummy", None, 8, None);
        assert!(mgr.is_ok());
    }

    /// config 路径：passthrough preset 构造
    #[test]
    fn config_path_passthrough_preset() {
        let mgr = create_manager_from_config("passthrough", None, 8, None);
        assert!(mgr.is_ok());
    }

    /// config 路径：完全未知 provider → 错误（既非插件也非预设）
    #[test]
    fn config_path_unknown_provider_errors() {
        let mgr = create_manager_from_config("no_such_thing", None, 8, None);
        assert!(mgr.is_err());
    }
}
