//! Embedding 插件实现
//!
//! 提供各种 Embedding 服务的插件实现：
//! - 云厂商：Cohere、阿里通义、火山引擎、智谱 AI、OpenAI
//! - 本地模型：Ollama、LocalAI

pub mod cohere;
pub mod tongyi;
pub mod volcengine;
pub mod zhipu;
pub mod openai;
pub mod ollama;
pub mod response_parse;

pub use cohere::CohereEmbeddingPlugin;
pub use tongyi::TongyiEmbeddingPlugin;
pub use volcengine::VolcEngineEmbeddingPlugin;
pub use zhipu::ZhipuEmbeddingPlugin;
pub use openai::OpenAIEmbeddingPlugin;
pub use ollama::OllamaEmbeddingPlugin;
