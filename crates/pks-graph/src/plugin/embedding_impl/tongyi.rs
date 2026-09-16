//! 阿里通义千问 Embedding 插件
//!
//! 支持 DashScope API，支持文本、图片、音频、视频向量化。
//! API 地址：https://dashscope.aliyuncs.com/api/v1/services/embeddings/text-embedding

use pks_plugin_core::embedding::EmbeddingPluginConfig;
use pks_plugin_core::embedding::{ContentType, EmbeddingPlugin};
use pks_plugin_core::registry::{Plugin, PluginCategory};

/// 阿里通义千问 Embedding 插件
pub struct TongyiEmbeddingPlugin {
    dimension: usize,
    #[cfg(feature = "remote-embed")]
    api_key: String,
    #[cfg(feature = "remote-embed")]
    text_model: String,
    #[cfg(feature = "remote-embed")]
    image_model: String,
    #[cfg(feature = "remote-embed")]
    audio_model: String,
    #[cfg(feature = "remote-embed")]
    video_model: String,
}

impl TongyiEmbeddingPlugin {
    /// 从配置创建插件
    #[cfg_attr(not(feature = "remote-embed"), allow(unused_variables))]
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            dimension: 1024,
            #[cfg(feature = "remote-embed")]
            api_key: config.api_key.clone().unwrap_or_default(),
            #[cfg(feature = "remote-embed")]
            text_model: config
                .text_model
                .clone()
                .unwrap_or_else(|| "text-embedding-v3".into()),
            #[cfg(feature = "remote-embed")]
            image_model: config
                .image_model
                .clone()
                .unwrap_or_else(|| "multimodal-embedding-v1".into()),
            #[cfg(feature = "remote-embed")]
            audio_model: config
                .audio_model
                .clone()
                .unwrap_or_else(|| "qwen-audio".into()),
            #[cfg(feature = "remote-embed")]
            video_model: config
                .video_model
                .clone()
                .unwrap_or_else(|| "qwen-vl".into()),
        }
    }
}

impl Plugin for TongyiEmbeddingPlugin {
    fn name(&self) -> &str {
        "embedding:tongyi.dashscope"
    }

    fn version(&self) -> (u32, u32, u32) {
        (1, 0, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Embedding
    }

    fn as_embedding_plugin(&self) -> Option<&dyn EmbeddingPlugin> {
        Some(self)
    }
}

impl EmbeddingPlugin for TongyiEmbeddingPlugin {
    fn supported_content_types(&self) -> Vec<ContentType> {
        vec![
            ContentType::Text,
            ContentType::Image,
            ContentType::Audio,
            ContentType::Video,
        ]
    }

    fn embed(&self, content: &str, content_type: ContentType) -> Result<Vec<f32>, String> {
        match content_type {
            ContentType::Text => self.embed_text(content),
            ContentType::Image => self.embed_image(content),
            ContentType::Audio => self.embed_audio(content),
            ContentType::Video => self.embed_video(content),
            _ => Err(format!("Tongyi does not support embedding of {:?} content type", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl TongyiEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://dashscope.aliyuncs.com/api/v1/services/embeddings/text-embedding";

        // SSRF 防护
        pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _text = text;
            Err("Tongyi embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            let body = serde_json::json!({
                "model": self.text_model,
                "input": {
                    "texts": [text]
                },
                "parameters": {
                    "dimension": self.dimension
                }
            });

            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(endpoint)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP request failed: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API returned error status: {}", resp.status()));
            }

            let resp_json: serde_json::Value =
                resp.json().map_err(|e| format!("failed to parse response: {}", e))?;

            crate::plugin::embedding_impl::response_parse::parse_tongyi(&resp_json)
        }
    }

    fn embed_image(&self, image_url: &str) -> Result<Vec<f32>, String> {
        let endpoint =
            "https://dashscope.aliyuncs.com/api/v1/services/embeddings/multimodal-embedding";

        // SSRF 防护
        pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;
        pks_obs::net_guard::validate_safe_url(image_url).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _image_url = image_url;
            Err("Tongyi image embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            let body = serde_json::json!({
                "model": self.image_model,
                "input": {
                    "image": image_url
                }
            });

            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(endpoint)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP request failed: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API returned error status: {}", resp.status()));
            }

            let resp_json: serde_json::Value =
                resp.json().map_err(|e| format!("failed to parse response: {}", e))?;

            crate::plugin::embedding_impl::response_parse::parse_tongyi(&resp_json)
        }
    }

    fn embed_audio(&self, audio_url: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://dashscope.aliyuncs.com/api/v1/services/embeddings/audio-embedding";

        // SSRF 防护
        pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;
        pks_obs::net_guard::validate_safe_url(audio_url).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _audio_url = audio_url;
            Err("Tongyi audio embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            let body = serde_json::json!({
                "model": self.audio_model,
                "input": {
                    "audio": audio_url
                }
            });

            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(endpoint)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP request failed: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API returned error status: {}", resp.status()));
            }

            let resp_json: serde_json::Value =
                resp.json().map_err(|e| format!("failed to parse response: {}", e))?;

            crate::plugin::embedding_impl::response_parse::parse_tongyi(&resp_json)
        }
    }

    fn embed_video(&self, video_url: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://dashscope.aliyuncs.com/api/v1/services/embeddings/video-embedding";

        // SSRF 防护
        pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;
        pks_obs::net_guard::validate_safe_url(video_url).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _video_url = video_url;
            Err("Tongyi video embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            let body = serde_json::json!({
                "model": self.video_model,
                "input": {
                    "video": video_url
                }
            });

            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(endpoint)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP request failed: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API returned error status: {}", resp.status()));
            }

            let resp_json: serde_json::Value =
                resp.json().map_err(|e| format!("failed to parse response: {}", e))?;

            crate::plugin::embedding_impl::response_parse::parse_tongyi(&resp_json)
        }
    }
}

#[cfg(test)]
mod tongyi_meta_tests {
    use super::*;
    use pks_plugin_core::embedding::EmbeddingPluginConfig;

    #[test]
    fn plugin_identity_metadata() {
        let cfg = EmbeddingPluginConfig::default();
        let p = TongyiEmbeddingPlugin::from_config(&cfg);
        assert_eq!(p.name(), "embedding:tongyi.dashscope");
        assert!(matches!(p.category(), PluginCategory::Embedding));
    }
}
