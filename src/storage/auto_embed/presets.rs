//! 向量服务预设配置
//!
//! 内置常用向量服务的默认配置，用户只需提供 API Key 即可使用。
//! 支持国内服务（智谱/通义/火山/千问/月之暗面/百度/小米）、本地服务（Ollama/LocalAI）、海外服务（OpenAI/Cohere）。

use super::provider::RemoteProviderConfig;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// 向量服务预设类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum EmbedPreset {
    /// 本地哈希嵌入（零依赖，用于测试）
    Dummy,
    /// 透传用户向量（不自动向量化）
    Passthrough,
    /// 智谱 AI
    Zhipu,
    /// 阿里通义千问
    Tongyi,
    /// 火山引擎（字节跳动）
    VolcEngine,
    /// 阿里千问（DashScope）
    Qwen,
    /// 月之暗面 Kimi
    Moonshot,
    /// 百度文心
    Baidu,
    /// 腾讯混元
    Hunyuan,
    /// Silicon Flow（硅基流动）
    SiliconFlow,
    /// 小米
    Xiaomi,
    /// 本地 Ollama
    Ollama,
    /// 本地 LocalAI
    LocalAI,
    /// OpenAI
    OpenAI,
    /// Cohere
    Cohere,
}

impl FromStr for EmbedPreset {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "dummy" => Ok(Self::Dummy),
            "passthrough" => Ok(Self::Passthrough),
            "zhipu" | "智谱" => Ok(Self::Zhipu),
            "tongyi" | "通义" => Ok(Self::Tongyi),
            "volcengine" | "火山" | "volc" | "bytedance" | "字节" => Ok(Self::VolcEngine),
            "qwen" | "千问" => Ok(Self::Qwen),
            "moonshot" | "月之暗面" | "kimi" => Ok(Self::Moonshot),
            "baidu" | "百度" | "wenxin" => Ok(Self::Baidu),
            "hunyuan" | "混元" | "tencent" | "腾讯" => Ok(Self::Hunyuan),
            "siliconflow" | "硅基" | "silicon" => Ok(Self::SiliconFlow),
            "xiaomi" | "小米" => Ok(Self::Xiaomi),
            "ollama" => Ok(Self::Ollama),
            "localai" => Ok(Self::LocalAI),
            "openai" => Ok(Self::OpenAI),
            "cohere" => Ok(Self::Cohere),
            _ => Err(format!("Unknown embed preset: {}", s)),
        }
    }
}

impl EmbedPreset {
    /// 获取预设的默认配置
    pub fn default_config(&self) -> Option<RemoteProviderConfig> {
        match self {
            Self::Zhipu => Some(RemoteProviderConfig {
                endpoint: "https://open.bigmodel.cn/api/paas/v4/embeddings".into(),
                api_key: String::new(),
                model: "embedding-3".into(),
                dimension: 2048,
                timeout_ms: 10000,
                cache_capacity: 10000,
            }),
            Self::Tongyi => Some(RemoteProviderConfig {
                endpoint:
                    "https://dashscope.aliyuncs.com/api/v1/services/embeddings/text-embedding"
                        .into(),
                api_key: String::new(),
                model: "text-embedding-v3".into(),
                dimension: 1024,
                timeout_ms: 10000,
                cache_capacity: 10000,
            }),
            Self::VolcEngine => Some(RemoteProviderConfig {
                endpoint: "https://ark.cn-beijing.volces.com/api/v3/embeddings".into(),
                api_key: String::new(),
                model: "doubao-embedding".into(),
                dimension: 2048,
                timeout_ms: 10000,
                cache_capacity: 10000,
            }),
            Self::Qwen => Some(RemoteProviderConfig {
                endpoint:
                    "https://dashscope.aliyuncs.com/api/v1/services/embeddings/text-embedding"
                        .into(),
                api_key: String::new(),
                model: "text-embedding-v3".into(),
                dimension: 1024,
                timeout_ms: 10000,
                cache_capacity: 10000,
            }),
            Self::Moonshot => Some(RemoteProviderConfig {
                endpoint: "https://api.moonshot.cn/v1/embeddings".into(),
                api_key: String::new(),
                model: "moonshot-v1-8k-embedding".into(),
                dimension: 1024,
                timeout_ms: 10000,
                cache_capacity: 10000,
            }),
            Self::Baidu => Some(RemoteProviderConfig {
                endpoint: "https://aip.baidubce.com/rpc/2.0/ai_custom/v1/wenxinworkshop/embeddings"
                    .into(),
                api_key: String::new(),
                model: "bge-large-zh".into(),
                dimension: 1024,
                timeout_ms: 15000,
                cache_capacity: 10000,
            }),
            Self::Hunyuan => Some(RemoteProviderConfig {
                endpoint: "https://api.hunyuan.cloud.tencent.com/v1/embeddings".into(),
                api_key: String::new(),
                model: "hunyuan-embedding".into(),
                dimension: 1024,
                timeout_ms: 10000,
                cache_capacity: 10000,
            }),
            Self::SiliconFlow => Some(RemoteProviderConfig {
                endpoint: "https://api.siliconflow.cn/v1/embeddings".into(),
                api_key: String::new(),
                model: "BAAI/bge-large-zh-v1.5".into(),
                dimension: 1024,
                timeout_ms: 10000,
                cache_capacity: 10000,
            }),
            Self::Ollama => Some(RemoteProviderConfig {
                endpoint: "http://localhost:11434/api/embeddings".into(),
                api_key: String::new(),
                model: "nomic-embed-text".into(),
                dimension: 768,
                timeout_ms: 30000,
                cache_capacity: 5000,
            }),
            Self::LocalAI => Some(RemoteProviderConfig {
                endpoint: "http://localhost:8080/v1/embeddings".into(),
                api_key: String::new(),
                model: "text-embedding-ada-002".into(),
                dimension: 1536,
                timeout_ms: 30000,
                cache_capacity: 5000,
            }),
            Self::OpenAI => Some(RemoteProviderConfig {
                endpoint: "https://api.openai.com/v1/embeddings".into(),
                api_key: String::new(),
                model: "text-embedding-3-small".into(),
                dimension: 1536,
                timeout_ms: 30000,
                cache_capacity: 10000,
            }),
            Self::Cohere => Some(RemoteProviderConfig {
                endpoint: "https://api.cohere.ai/v1/embed".into(),
                api_key: String::new(),
                model: "embed-multilingual-v3.0".into(),
                dimension: 1024,
                timeout_ms: 30000,
                cache_capacity: 10000,
            }),
            _ => None,
        }
    }

    /// 获取预设的默认维度
    pub fn default_dimension(&self) -> usize {
        match self {
            Self::Zhipu => 2048,
            Self::Tongyi => 1024,
            Self::VolcEngine => 2048,
            Self::Qwen => 1024,
            Self::Moonshot => 1024,
            Self::Baidu => 1024,
            Self::Hunyuan => 1024,
            Self::SiliconFlow => 1024,
            Self::Ollama => 768,
            Self::LocalAI => 1536,
            Self::OpenAI => 1536,
            Self::Cohere => 1024,
            Self::Dummy => 256,
            _ => 0,
        }
    }

    /// 是否是远程服务（需要 API Key）
    pub fn is_remote(&self) -> bool {
        matches!(
            self,
            Self::Zhipu
                | Self::Tongyi
                | Self::VolcEngine
                | Self::Qwen
                | Self::Moonshot
                | Self::Baidu
                | Self::Hunyuan
                | Self::SiliconFlow
                | Self::OpenAI
                | Self::Cohere
        )
    }

    /// 是否是本地服务（不需要 API Key）
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Ollama | Self::LocalAI)
    }
}

/// 向量服务配置（从配置文件解析）
///
/// 🟠-4 修复（审计报告 26）：`api_key`/`secret_key` 在 Debug 输出和 Serialize
/// （配置转储）中脱敏，避免凭据泄漏到日志/序列化产物。Deserialize 仍可从配置
/// 文件读取（脱敏只影响输出方向）。
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbedServiceConfig {
    /// 服务名称（预设名称或自定义）
    pub provider: String,
    /// API Key（远程服务必需）— Debug/Serialize 脱敏
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    /// Secret Key（百度文心需要）— Debug/Serialize 脱敏
    #[serde(skip_serializing)]
    pub secret_key: Option<String>,
    /// 模型名称
    pub model: Option<String>,
    /// 向量维度
    pub dimension: Option<usize>,
    /// API 端点（覆盖预设默认值）
    pub base_url: Option<String>,
    /// 批量大小
    pub batch_size: Option<usize>,
    /// 超时时间（毫秒）
    pub timeout_ms: Option<u64>,
    /// 最大重试次数
    pub max_retries: Option<u32>,
}

impl std::fmt::Debug for EmbedServiceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // api_key/secret_key 仅显示是否已设置，不打印明文。
        f.debug_struct("EmbedServiceConfig")
            .field("provider", &self.provider)
            .field(
                "api_key",
                &self.api_key.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "secret_key",
                &self.secret_key.as_ref().map(|_| "<redacted>"),
            )
            .field("model", &self.model)
            .field("dimension", &self.dimension)
            .field("base_url", &self.base_url)
            .field("batch_size", &self.batch_size)
            .field("timeout_ms", &self.timeout_ms)
            .field("max_retries", &self.max_retries)
            .finish()
    }
}

impl EmbedServiceConfig {
    /// 从预设名称创建配置
    pub fn from_preset(preset: &EmbedPreset) -> Self {
        Self {
            provider: format!("{:?}", preset).to_lowercase(),
            api_key: None,
            secret_key: None,
            model: None,
            dimension: None,
            base_url: None,
            batch_size: None,
            timeout_ms: None,
            max_retries: None,
        }
    }

    /// 创建 RemoteProviderConfig
    pub fn to_remote_config(&self) -> Result<RemoteProviderConfig, String> {
        let preset = EmbedPreset::from_str(&self.provider)
            .map_err(|e| format!("未知的 provider: {} ({})", self.provider, e))?;

        let mut config = preset
            .default_config()
            .ok_or_else(|| format!("provider {} 不支持远程配置", self.provider))?;

        // 覆盖预设默认值
        if let Some(ref api_key) = self.api_key {
            config.api_key = api_key.clone();
        }
        if let Some(ref model) = self.model {
            config.model = model.clone();
        }
        if let Some(dimension) = self.dimension {
            config.dimension = dimension;
        }
        if let Some(ref base_url) = self.base_url {
            config.endpoint = base_url.clone();
        }
        if let Some(timeout_ms) = self.timeout_ms {
            config.timeout_ms = timeout_ms;
        }

        // 验证 API Key
        if preset.is_remote() && config.api_key.is_empty() {
            return Err(format!("provider {} 需要 api_key", self.provider));
        }

        Ok(config)
    }
}

/// per-table 向量化配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TableEmbedConfig {
    /// 该表使用的 provider
    pub provider: String,
    /// 向量维度
    pub dimension: usize,
    /// 需要向量化的字段（为空则向量化所有文本字段）
    pub vectorize_fields: Vec<String>,
    /// 跳过的字段
    pub skip_fields: Vec<String>,
}

impl Default for TableEmbedConfig {
    fn default() -> Self {
        Self {
            provider: "passthrough".into(),
            dimension: 0,
            vectorize_fields: Vec::new(),
            skip_fields: Vec::new(),
        }
    }
}

/// 全局向量化配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbedGlobalConfig {
    /// 默认 provider
    pub provider: String,
    /// 默认维度
    pub dimension: usize,
    /// per-table 配置
    pub tables: std::collections::HashMap<String, TableEmbedConfig>,
    /// 各服务配置
    pub zhipu: Option<EmbedServiceConfig>,
    pub tongyi: Option<EmbedServiceConfig>,
    pub moonshot: Option<EmbedServiceConfig>,
    pub baidu: Option<EmbedServiceConfig>,
    pub ollama: Option<EmbedServiceConfig>,
    pub localai: Option<EmbedServiceConfig>,
    pub openai: Option<EmbedServiceConfig>,
    pub cohere: Option<EmbedServiceConfig>,
    /// 缓存配置
    pub cache: EmbedCacheConfig,
    /// 降级配置
    pub fallback: EmbedFallbackConfig,
}

/// 缓存配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbedCacheConfig {
    pub enabled: bool,
    pub capacity: usize,
    pub ttl_secs: u64,
}

impl Default for EmbedCacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            capacity: 10000,
            ttl_secs: 3600,
        }
    }
}

/// 降级配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbedFallbackConfig {
    pub enabled: bool,
    pub strategy: String,
    pub warn_user: bool,
}

impl Default for EmbedFallbackConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            strategy: "bm25".into(),
            warn_user: true,
        }
    }
}

impl Default for EmbedGlobalConfig {
    fn default() -> Self {
        Self {
            provider: "passthrough".into(),
            dimension: 0,
            tables: std::collections::HashMap::new(),
            zhipu: None,
            tongyi: None,
            moonshot: None,
            baidu: None,
            ollama: None,
            localai: None,
            openai: None,
            cohere: None,
            cache: EmbedCacheConfig::default(),
            fallback: EmbedFallbackConfig::default(),
        }
    }
}

impl EmbedGlobalConfig {
    /// 获取指定表的配置
    pub fn get_table_config(&self, table: &str) -> TableEmbedConfig {
        self.tables
            .get(table)
            .cloned()
            .unwrap_or_else(|| TableEmbedConfig {
                provider: self.provider.clone(),
                dimension: self.dimension,
                vectorize_fields: Vec::new(),
                skip_fields: Vec::new(),
            })
    }

    /// 获取指定服务的配置
    pub fn get_service_config(&self, provider: &str) -> Option<EmbedServiceConfig> {
        match provider {
            "zhipu" => self.zhipu.clone(),
            "tongyi" => self.tongyi.clone(),
            "moonshot" => self.moonshot.clone(),
            "baidu" => self.baidu.clone(),
            "ollama" => self.ollama.clone(),
            "localai" => self.localai.clone(),
            "openai" => self.openai.clone(),
            "cohere" => self.cohere.clone(),
            _ => None,
        }
    }
}
