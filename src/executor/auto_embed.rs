//! Auto-Embed 模块 - 负责处理自动嵌入相关操作
//!
//! 职责：
//! 1. 配置嵌入提供者 → 更新全局 EMBED_CONFIG / EMBED_MANAGER
//! 2. 查询嵌入状态 → 读取全局 EMBED_CONFIG / EMBED_MANAGER
//! 3. 执行文本自动向量化 → 通过 EMBED_MANAGER.embed()

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::auto_embed::{AutoEmbedManager, EmbedConfig, EmbedPreset};
use serde_json::json;
use std::collections::HashMap;
use std::str::FromStr;

/// 从配置创建 AutoEmbedManager
fn create_manager_from_config(
    provider: &str,
    api_key: Option<&str>,
    dimension: usize,
    endpoint: Option<&str>,
) -> PksResult<AutoEmbedManager> {
    // 尝试解析为预设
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
                    crate::error::PksError::ConfigError(format!("预设 {} 不支持远程配置", provider))
                })?;

                // 设置 API Key
                if let Some(key) = api_key {
                    config.api_key = key.to_string();
                } else if config.api_key.is_empty() && preset.is_remote() {
                    return Err(crate::error::PksError::ConfigError(format!(
                        "provider {} 需要 api_key",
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
        "未知的 provider: {}，支持的值：dummy/passthrough/zhipu/tongyi/moonshot/baidu/ollama/localai/openai/cohere",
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
        };

        // 更新全局状态
        {
            let mut cfg = self.embed_config().write().map_err(|e| {
                crate::error::PksError::Internal(format!("获取嵌入配置锁失败: {}", e))
            })?;
            *cfg = config;
        }
        {
            let mut mgr = self.embed_manager().write().map_err(|e| {
                crate::error::PksError::Internal(format!("获取嵌入管理器锁失败: {}", e))
            })?;
            *mgr = manager;
        }

        let cfg = self
            .embed_config()
            .read()
            .map_err(|e| crate::error::PksError::Internal(format!("获取嵌入配置锁失败: {}", e)))?;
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
            .map_err(|e| crate::error::PksError::Internal(format!("获取嵌入配置锁失败: {}", e)))?;
        let mgr = self.embed_manager().read().map_err(|e| {
            crate::error::PksError::Internal(format!("获取嵌入管理器锁失败: {}", e))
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
            .ok_or_else(|| crate::error::PksError::ValidationError("需要 text 字段".into()))?;

        let mgr = self.embed_manager().read().map_err(|e| {
            crate::error::PksError::Internal(format!("获取嵌入管理器锁失败: {}", e))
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
