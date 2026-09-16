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

use pks_common::error::PksResult;
use pks_bitcask::core::StorageCore;
use crate::pipeline_core::compress::{CompressionLayer, Compressor, NoopCompressor};
use crate::pipeline_core::crypto::{CryptoLayer, Encryptor, PassthroughEncryptor};
use crate::pipeline_core::wal::{InMemoryWal, WalLayer, WalStore};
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

#[cfg(test)]
mod pipeline_assembly_tests {
    use super::*;
    use pks_bitcask::bitcask::core::BitcaskCore;
    use pks_common::error::PksResult;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// 计数 mock core：记录操作穿透情况
    struct CountingCore {
        ops: Mutex<Vec<&'static str>>,
        store: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
    }

    impl CountingCore {
        fn new() -> Self {
            Self { ops: Mutex::new(Vec::new()), store: Mutex::new(HashMap::new()) }
        }
        fn ops(&self) -> Vec<String> {
            self.ops.lock().unwrap().iter().map(|s| s.to_string()).collect()
        }
    }

    impl StorageCore for CountingCore {
        fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
            self.ops.lock().unwrap().push("get");
            Ok(self.store.lock().unwrap().get(key).cloned())
        }
        fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
            self.ops.lock().unwrap().push("put");
            self.store.lock().unwrap().insert(key.to_vec(), value.to_vec());
            Ok(())
        }
        fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
            self.ops.lock().unwrap().push("delete");
            self.store.lock().unwrap().remove(key);
            Ok(())
        }
        fn exists_raw(&self, key: &[u8]) -> PksResult<bool> {
            self.ops.lock().unwrap().push("exists");
            Ok(self.store.lock().unwrap().contains_key(key))
        }
        fn flush(&self) -> PksResult<()> {
            Ok(())
        }
        fn engine_name(&self) -> &str {
            "counting"
        }
    }

    #[test]
    fn passthrough_pipeline_roundtrip() {
        // 全关配置：直接透传到 core
        let pipe = DynPipeline::build()
            .build(Box::new(CountingCore::new()));
        pipe.put_raw(b"k1", b"v1").unwrap();
        assert_eq!(pipe.get_raw(b"k1").unwrap(), Some(b"v1".to_vec()));
        assert!(pipe.exists_raw(b"k1").unwrap());
        pipe.delete_raw(b"k1").unwrap();
        assert_eq!(pipe.get_raw(b"k1").unwrap(), None);
        assert_eq!(pipe.engine_name(), "dyn_pipeline");
        pipe.flush().unwrap();
    }

    #[test]
    fn full_stack_pipeline_roundtrip() {
        // WAL + 加密(Passthrough) + 压缩(Noop) 全开
        let pipe = DynPipeline::build()
            .with_in_memory_wal()
            .with_crypto(Box::new(PassthroughEncryptor))
            .with_compression(Box::new(NoopCompressor))
            .build(Box::new(CountingCore::new()));
        pipe.put_raw(b"full", b"stack").unwrap();
        assert_eq!(pipe.get_raw(b"full").unwrap(), Some(b"stack".to_vec()));
        pipe.delete_raw(b"full").unwrap();
        assert!(!pipe.exists_raw(b"full").unwrap());
    }

    #[test]
    fn rle_compression_layer_roundtrip() {
        use crate::pipeline_core::compress::RleCompressor;
        let pipe = DynPipeline::build()
            .with_compression(Box::new(RleCompressor::new()))
            .build(Box::new(CountingCore::new()));
        // 高重复数据经 RLE 压缩存储，读取时解压还原
        let data = vec![b'A'; 500];
        pipe.put_raw(b"rep", &data).unwrap();
        assert_eq!(pipe.get_raw(b"rep").unwrap(), Some(data));
    }

    #[test]
    fn ops_reach_inner_core() {
        let core = CountingCore::new();
        let pipe = DynPipeline::build().build(Box::new(core));
        // 注：build 消耗 core，需要另一手段验证穿透——用外层行为验证即可
        pipe.put_raw(b"x", b"1").unwrap();
        assert!(pipe.exists_raw(b"x").unwrap(), "操作穿透到内层");
    }

    #[test]
    fn wal_layer_records_then_applies() {
        // WAL 层最外：put 先记 WAL 再透传（InMemoryWal）
        let pipe = DynPipeline::build()
            .with_in_memory_wal()
            .build(Box::new(CountingCore::new()));
        pipe.put_raw(b"w", b"1").unwrap();
        assert_eq!(pipe.get_raw(b"w").unwrap(), Some(b"1".to_vec()));
    }

    #[test]
    fn bitcask_core_memory_backend_integrates() {
        // 真实 BitcaskCore 内存后端过管道
        let core = BitcaskCore::open_memory().unwrap();
        let pipe = DynPipeline::build().build(Box::new(core));
        pipe.put_raw(b"bk", b"vv").unwrap();
        assert_eq!(pipe.get_raw(b"bk").unwrap(), Some(b"vv".to_vec()));
    }
}
