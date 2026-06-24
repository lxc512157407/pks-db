//! 自动嵌入管理器
//!
//! 持有当前激活的 EmbeddingProvider，提供统一的嵌入接口。
//! 默认 Passthrough（不做嵌入），可切换为 Dummy/Remote/自定义。

use super::provider::{DummyProvider, EmbeddingProvider, PassthroughProvider};
use crate::error::{PksError, PksResult};

/// 自动嵌入管理器
///
/// 使用方式：
///   let mgr = AutoEmbedManager::new();
///   mgr.set_provider(Box::new(DummyProvider::new(128)));
///   let vec = mgr.embed("hello world");
pub struct AutoEmbedManager {
    provider: Box<dyn EmbeddingProvider>,
}

impl AutoEmbedManager {
    /// 创建默认管理器（Passthrough，不做嵌入）
    pub fn new() -> Self {
        AutoEmbedManager {
            provider: Box::new(PassthroughProvider),
        }
    }

    /// 创建带 Dummy Provider 的管理器（用于测试）
    pub fn new_dummy(dim: usize) -> Self {
        AutoEmbedManager {
            provider: Box::new(DummyProvider::new(dim)),
        }
    }

    /// 切换嵌入 Provider
    pub fn set_provider(&mut self, provider: Box<dyn EmbeddingProvider>) {
        self.provider = provider;
    }

    /// 嵌入单条文本并校验 provider 维度。
    ///
    /// B127 真正修复：Provider 失败必须向调用方传播，禁止返回空向量或 panic。
    pub fn embed(&self, text: &str) -> PksResult<Vec<f32>> {
        let embedding = self
            .provider
            .embed(text)
            .map_err(|e| PksError::Internal(format!("embedding provider failed: {}", e)))?;
        let expected = self.provider.dimension();
        if expected > 0 && embedding.len() != expected {
            return Err(PksError::ValidationError(format!(
                "embedding dimension mismatch: expected {}, actual {}",
                expected,
                embedding.len()
            )));
        }
        Ok(embedding)
    }

    /// 兼容旧调用名：与 embed 相同，均返回 Result。
    pub fn try_embed(&self, text: &str) -> PksResult<Vec<f32>> {
        self.embed(text)
    }

    /// 批量嵌入
    pub fn embed_batch(&self, texts: &[&str]) -> PksResult<Vec<Vec<f32>>> {
        let embeddings = self
            .provider
            .embed_batch(texts)
            .map_err(|e| PksError::Internal(format!("embedding provider failed: {}", e)))?;
        let expected = self.provider.dimension();
        if expected > 0 {
            for embedding in &embeddings {
                if embedding.len() != expected {
                    return Err(PksError::ValidationError(format!(
                        "embedding dimension mismatch: expected {}, actual {}",
                        expected,
                        embedding.len()
                    )));
                }
            }
        }
        Ok(embeddings)
    }

    /// 当前 Provider 的输出维度
    pub fn dimension(&self) -> usize {
        self.provider.dimension()
    }

    /// 是否启用了自动嵌入（非 Passthrough）
    pub fn is_enabled(&self) -> bool {
        self.provider.dimension() > 0
    }

    /// Provider 名称
    pub fn provider_name(&self) -> &str {
        self.provider.name()
    }
}

impl Default for AutoEmbedManager {
    fn default() -> Self {
        Self::new()
    }
}
