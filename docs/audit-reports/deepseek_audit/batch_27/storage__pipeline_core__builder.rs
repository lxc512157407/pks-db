//! PipelineBuilder — 动态组装存储管道。
//!
//! 职责：根据配置动态构建 StorageCore 的装饰链。
//!
//! 组装顺序（从外到内）：
//! ```text
//!   用户 → WalLayer → CryptoLayer → CompressionLayer → BitcaskCore
//! ```
//!
//! 读取时按相反顺序解包。

use crate::error::PksResult;
use crate::storage::core::StorageCore;
use crate::storage::pipeline_core::compress::{CompressionLayer, Compressor, NoopCompressor};
use crate::storage::pipeline_core::crypto::{CryptoLayer, Encryptor, PassthroughEncryptor};
use crate::storage::pipeline_core::wal::{InMemoryWal, WalLayer, WalStore};
use std::sync::Arc;

/// 管道配置 — 控制各层是否启用
#[derive(Debug, Clone, Default)]
pub struct PipelineConfig {
    /// 是否启用 WAL
    pub enable_wal: bool,
    /// 是否启用加密
    pub enable_crypto: bool,
    /// 是否启用压缩
    pub enable_compression: bool,
}

impl PipelineConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_wal(mut self) -> Self {
        self.enable_wal = true;
        self
    }

    pub fn with_crypto(mut self) -> Self {
        self.enable_crypto = true;
        self
    }

    pub fn with_compression(mut self) -> Self {
        self.enable_compression = true;
        self
    }
}

/// 动态管道存储 — 类型擦除的分层存储
pub struct DynPipeline {
    inner: Box<dyn StorageCore>,
}

impl DynPipeline {
    /// 使用 Builder 构建管道
    pub fn build() -> PipelineBuilder {
        PipelineBuilder::new()
    }
}

impl StorageCore for DynPipeline {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        self.inner.get_raw(key)
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        self.inner.put_raw(key, value)
    }

    fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
        self.inner.delete_raw(key)
    }

    fn exists_raw(&self, key: &[u8]) -> PksResult<bool> {
        self.inner.exists_raw(key)
    }

    fn flush(&self) -> PksResult<()> {
        self.inner.flush()
    }

    fn engine_name(&self) -> &str {
        "dyn_pipeline"
    }
}

/// PipelineBuilder — 链式构建存储管道
pub struct PipelineBuilder {
    config: PipelineConfig,
    wal_store: Option<Arc<dyn WalStore>>,
    encryptor: Option<Box<dyn Encryptor>>,
    compressor: Option<Box<dyn Compressor>>,
}

impl PipelineBuilder {
    pub fn new() -> Self {
        Self {
            config: PipelineConfig::new(),
            wal_store: None,
            encryptor: None,
            compressor: None,
        }
    }

    /// 启用 WAL（使用自定义 WAL 存储）
    pub fn with_wal(mut self, wal: Arc<dyn WalStore>) -> Self {
        self.config.enable_wal = true;
        self.wal_store = Some(wal);
        self
    }

    /// 启用 WAL（使用内存 WAL）
    pub fn with_in_memory_wal(mut self) -> Self {
        self.config.enable_wal = true;
        self.wal_store = Some(Arc::new(InMemoryWal::new()));
        self
    }

    /// 启用加密
    pub fn with_crypto(mut self, encryptor: Box<dyn Encryptor>) -> Self {
        self.config.enable_crypto = true;
        self.encryptor = Some(encryptor);
        self
    }

    /// 启用压缩
    pub fn with_compression(mut self, compressor: Box<dyn Compressor>) -> Self {
        self.config.enable_compression = true;
        self.compressor = Some(compressor);
        self
    }

    /// 组装管道
    ///
    /// 组装顺序：core → compression → crypto → wal（从内到外）
    pub fn build(self, core: Box<dyn StorageCore>) -> DynPipeline {
        let mut inner: Box<dyn StorageCore> = core;

        // 压缩必须位于最内层，保证读取时先解密再解压。
        if self.config.enable_compression {
            let comp = self.compressor.unwrap_or_else(|| Box::new(NoopCompressor));
            inner = Box::new(CompressionLayer::new(inner, comp));
        }

        // 加密包裹压缩层，避免 WAL 记录明文写入之后的存储内容。
        if self.config.enable_crypto {
            let enc = self
                .encryptor
                .unwrap_or_else(|| Box::new(PassthroughEncryptor));
            inner = Box::new(CryptoLayer::new(inner, enc));
        }

        // WAL 位于最外层，先记录用户原始写入意图再交给下层处理。
        if self.config.enable_wal {
            let wal = self
                .wal_store
                .unwrap_or_else(|| Arc::new(InMemoryWal::new()));
            inner = Box::new(WalLayer::new(inner, wal));
        }

        DynPipeline { inner }
    }
}

impl Default for PipelineBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_builder_starts_with_all_layers_disabled() {
        let builder = PipelineBuilder::new();

        assert!(!builder.config.enable_wal);
        assert!(!builder.config.enable_crypto);
        assert!(!builder.config.enable_compression);
        assert!(builder.wal_store.is_none());
        assert!(builder.encryptor.is_none());
        assert!(builder.compressor.is_none());
    }
}
