//! Embedding 插件子系统边界/异常测试
//!
//! 补 `plugin_boundary_tests.rs` 未覆盖的 embedding 子系统边界：
//! - ContentType 解析边界（空串、前后空白、大小写、未知值、as_str/from_str 往返）
//! - embed / embed_batch 的内容边界（空内容、单元素批次）
//! - dimension 对支持类型返回正值
//! - embed_image 的 SSRF 内网 IP 拦截（铁律：攻击/异常边界）
//!
//! 铁律 16：测试 public API 放 tests/；铁律 17：AAA 三段式 + 精确断言。

use crate::plugin::{
    CohereEmbeddingPlugin, ContentType, EmbeddingPlugin, EmbeddingPluginConfig,
    OpenAIEmbeddingPlugin,
};

// === ContentType 解析边界 ===

/// from_str 大小写不敏感（内部 to_lowercase）。
#[test]
fn content_type_from_str_is_case_insensitive() {
    // Arrange & Act & Assert
    assert_eq!(ContentType::from_str("TEXT"), Some(ContentType::Text));
    assert_eq!(ContentType::from_str("Text"), Some(ContentType::Text));
    assert_eq!(
        ContentType::from_str("DoCuMeNt"),
        Some(ContentType::Document)
    );
    assert_eq!(ContentType::from_str("IMG"), Some(ContentType::Image));
    assert_eq!(ContentType::from_str("SOUND"), Some(ContentType::Audio));
}

/// from_str 空串返回 None（边界：零长度输入）。
#[test]
fn content_type_from_str_empty_returns_none() {
    assert_eq!(ContentType::from_str(""), None);
}

/// from_str 不自动 trim：前后空白无法匹配（文档化调用方需自行 trim）。
#[test]
fn content_type_from_str_does_not_trim_whitespace() {
    // Arrange & Act & Assert — to_lowercase 不去空白，故带空白的串落 `_ => None`
    assert_eq!(ContentType::from_str(" text"), None);
    assert_eq!(ContentType::from_str("text "), None);
    assert_eq!(ContentType::from_str("\ttext"), None);
}

/// from_str 未知/拼错的值返回 None。
#[test]
fn content_type_from_str_unknown_returns_none() {
    assert_eq!(ContentType::from_str("textimage"), None);
    assert_eq!(ContentType::from_str("code"), None);
    assert_eq!(ContentType::from_str("null"), None);
}

/// as_str / from_str 对全部五种类型可往返。
#[test]
fn content_type_as_str_round_trips_through_from_str() {
    for ct in [
        ContentType::Text,
        ContentType::Image,
        ContentType::Audio,
        ContentType::Video,
        ContentType::Document,
    ] {
        assert_eq!(
            ContentType::from_str(ct.as_str()),
            Some(ct),
            "as_str/from_str 往返失败: {:?}",
            ct
        );
    }
}

// === embed / embed_batch 内容边界 ===

/// embed 空内容字符串不 panic，仍返回错误（feature 关闭）。
#[test]
fn embed_empty_content_returns_err_without_panic() {
    // Arrange
    let plugin = CohereEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "cohere".into(),
        ..Default::default()
    });

    // Act
    let result = plugin.embed("", ContentType::Text);

    // Assert — 空内容不影响 feature-off 早返回
    assert!(result.is_err(), "空内容 embed 应返回 Err");
}

/// embed_batch 单元素批次走默认实现并返回错误。
#[test]
fn embed_batch_single_element_returns_err() {
    // Arrange
    let plugin = OpenAIEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "openai".into(),
        ..Default::default()
    });

    // Act
    let result = plugin.embed_batch(&["solo"], ContentType::Text);

    // Assert
    assert!(result.is_err(), "单元素批次应随 embed 失败而失败");
}

/// dimension 对每个支持的内容类型返回正值（边界：零/负值无意义）。
#[test]
fn dimension_is_positive_for_every_supported_type() {
    // Arrange
    let plugin = CohereEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "cohere".into(),
        ..Default::default()
    });

    // Act & Assert
    for ct in plugin.supported_content_types() {
        assert!(
            plugin.dimension(ct) > 0,
            "dimension 对支持类型 {:?} 应为正值",
            ct
        );
    }
}

// === SSRF 边界：embed_image 拦截内网 IP 内容 URL ===

/// Cohere embed_image 对公网图片 URL 放行（到达 feature-off），对内网回环 IP 拦截。
///
/// 验证插件在向量化图片前对内容 URL 调用 net_guard::validate_safe_url，拦截
/// 127.0.0.1 等内网地址（SSRF 防护边界）。
#[test]
fn cohere_embed_image_blocks_internal_ip_content_url() {
    // Arrange
    let plugin = CohereEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "cohere".into(),
        ..Default::default()
    });

    // Act & Assert — 公网 URL 通过 SSRF 校验，到达 feature-off（remote-embed 错误）
    let public_err = plugin
        .embed("https://example.com/img.png", ContentType::Image)
        .expect_err("公网图片 URL embed 应返回 Err");
    assert!(
        public_err.contains("remote-embed"),
        "公网 URL 应通过 SSRF 到达 feature-off，实际: {public_err}"
    );

    // Act & Assert — 内网回环 IP 被 SSRF 拦截，不到达 feature-off（错误信息无 remote-embed）
    let internal_err = plugin
        .embed("http://127.0.0.1:8080/evil.png", ContentType::Image)
        .expect_err("内网 IP embed 应返回 Err");
    assert!(
        !internal_err.contains("remote-embed"),
        "内网回环 IP 应被 SSRF 拦截，实际: {internal_err}"
    );
}
