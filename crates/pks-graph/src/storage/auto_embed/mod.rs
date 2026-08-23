//! Auto-Embedding 自动向量化管线
//!
//! 设计原则：
//!   - 零侵入：默认 PassthroughProvider（不做任何嵌入），现有代码无变化
//!   - 嵌入式优先：DummyProvider 纯 Rust 本地推理，零外部依赖
//!   - 可扩展：EmbeddingProvider trait 支持 ONNX/REST/自定义实现
//!   - 批量友好：embed_batch() 支持攒批后一次性推理
//!
//! 三种 Provider：
//!   1. PassthroughProvider — 默认，直接透传用户提供的向量（零开销）
//!   2. DummyProvider — 简单哈希嵌入，纯 Rust，用于测试和演示
//!   3. RemoteProvider — 调用远程 API（OpenAI/Cohere 等），需要 `remote-embed` feature
//!
//! 写入路径集成：
//!   HybridSearcher::insert() → 检测 text 字段 → provider.embed(text) → 自动生成向量

mod config;
mod manager;
mod plugin_adapter;
mod presets;
mod provider;
pub use config::EmbedConfig;
pub use manager::AutoEmbedManager;
pub use plugin_adapter::PluginEmbeddingProvider;
pub use presets::{
    EmbedCacheConfig, EmbedFallbackConfig, EmbedGlobalConfig, EmbedPreset, EmbedServiceConfig,
    TableEmbedConfig,
};
pub use provider::{
    DUMMY_PROVIDER_SALT, DummyProvider, EmbeddingProvider, PassthroughProvider, RemoteProvider,
    RemoteProviderConfig,
};
