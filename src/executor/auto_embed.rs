//! Auto-Embed 模块 - 负责处理自动嵌入相关操作
//!
//! 职责：
//! 1. 配置嵌入提供者 → 更新全局 EMBED_CONFIG / EMBED_MANAGER
//! 2. 查询嵌入状态 → 读取全局 EMBED_CONFIG / EMBED_MANAGER
//! 3. 执行文本自动向量化 → 通过 EMBED_MANAGER.embed()

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::auto_embed::{AutoEmbedManager, DummyProvider, EmbedConfig};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 配置 Auto-Embed 提供者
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
            .unwrap_or(128) as usize;

        // 构建新的 EmbedConfig
        let config = EmbedConfig {
            enabled: true,
            provider_type: provider.to_string(),
            dimension,
            target_fields: Vec::new(),
            remote_endpoint: None,
        };

        // 根据 provider 类型创建对应的 AutoEmbedManager
        let manager: AutoEmbedManager = match provider {
            "dummy" => AutoEmbedManager::new_dummy(dimension),
            _ => {
                let mut mgr = AutoEmbedManager::new();
                mgr.set_provider(Box::new(DummyProvider::new(dimension)));
                mgr
            }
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
        let embedding = mgr.embed(text);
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
