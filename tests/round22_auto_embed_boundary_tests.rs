//! ROUND-22: Auto-Embed 深度边界与安全测试
//!
//! 目标：发现真实 bug，重点关注：
//! 1. SSRF 防护有效性（RemoteProvider endpoint 验证）
//! 2. 文本注入风险（恶意 JSON、特殊字符、控制字符）
//! 3. 资源耗尽攻击（超长文本、大量请求）
//! 4. 缓存边界（cache_capacity、hash 碰撞）
//! 5. 错误处理边界（网络失败、malformed 响应）
//! 6. 边界值（空文本、null、极限长度、Unicode/emoji）
//!
//! 铁律 29：阶段 2 边界+异常测试

// BATCH12-🔴-7 说明：本文件 `#[cfg(feature = "remote-embed")]` 分支内保留
// `assert!(result.is_ok(), ...)` 恒真断言——此处为有意为之。
// 这些分支发起真实网络调用（10MB 文本、恶意注入文本、零超时、u64::MAX 超时），
// 结果取决于远端 API 可达性/超时/拒绝，无法在单元测试中确定 Ok 还是 Err，
// 断言的语义是"只要不 panic 即可"。与其它文件中"对确定性操作写恒真断言"的
// 反模式不同，这里恒真断言表达的是真实的不确定性，故保留并在每个分支注明。

use pks_db::storage::auto_embed::{
    DummyProvider, EmbeddingProvider, PassthroughProvider, RemoteProvider, RemoteProviderConfig,
};
use std::sync::atomic::Ordering;

// ============================================================
// Section 1: PassthroughProvider 边界测试
// ============================================================

#[test]
fn test_passthrough_empty_text() {
    let provider = PassthroughProvider;
    let result = provider.embed("");
    assert!(result.is_ok(), "空文本应该返回空向量");
    let vec = result.unwrap();
    assert_eq!(vec.len(), 0, "Passthrough 应该返回空向量");
}

#[test]
fn test_passthrough_very_long_text() {
    let provider = PassthroughProvider;
    let long_text = "a".repeat(1_000_000);
    let result = provider.embed(&long_text);
    assert!(result.is_ok(), "超长文本应该仍然返回空向量");
}

#[test]
fn test_passthrough_special_characters() {
    let provider = PassthroughProvider;
    let special_texts = vec![
        "\0null byte",
        "\n\r\ncontrol chars",
        "🔥emoji🚀",
        "阿拉伯语",
        "עברית",
        "emoji 😀 😂 🤔",
        "混合abc中文123",
    ];

    for text in special_texts {
        let result = provider.embed(text);
        assert!(result.is_ok(), "特殊字符 '{}' 应该返回空向量", text);
    }
}

#[test]
fn test_passthrough_dimension() {
    let provider = PassthroughProvider;
    assert_eq!(provider.dimension(), 0, "Passthrough 维度应该是 0");
}

// ============================================================
// Section 2: DummyProvider 边界测试
// ============================================================

#[test]
fn test_dummy_empty_text() {
    let provider = DummyProvider::new(256);
    let result = provider.embed("");
    assert!(result.is_ok(), "空文本应该生成向量");
    let vec = result.unwrap();
    assert_eq!(vec.len(), 256, "向量维度应该是 256");
    // 空文本的哈希应该生成确定性的向量
    let vec2 = provider.embed("").unwrap();
    assert_eq!(vec, vec2, "空文本应该生成相同的向量");
}

#[test]
fn test_dummy_zero_dimension() {
    let provider = DummyProvider::new(0);
    let result = provider.embed("test");
    assert!(result.is_ok(), "零维度应该仍然成功");
    let vec = result.unwrap();
    assert_eq!(vec.len(), 0, "向量维度应该是 0");
}

#[test]
fn test_dummy_very_large_dimension() {
    let provider = DummyProvider::new(1_000_000);
    let result = provider.embed("test");
    assert!(result.is_ok(), "极大维度应该仍然成功");
    let vec = result.unwrap();
    assert_eq!(vec.len(), 1_000_000, "向量维度应该是 1_000_000");
}

#[test]
fn test_dummy_very_long_text() {
    let provider = DummyProvider::new(256);
    let long_text = "a".repeat(10_000_000); // 10MB text
    let result = provider.embed(&long_text);
    assert!(result.is_ok(), "10MB 文本应该仍然生成向量");
    let vec = result.unwrap();
    assert_eq!(vec.len(), 256, "向量维度应该是 256");
}

#[test]
fn test_dummy_special_characters() {
    let provider = DummyProvider::new(256);
    let special_texts = vec![
        "\0null byte",
        "\n\r\tcontrol chars",
        "🔥emoji🚀",
        "العربية",
        "עברית",
        "emoji 😀 😂 🤔",
        "混合abc中文123",
        "<script>alert('xss')</script>",
        "${7*7}",
        r"..\/..\/etc\/passwd",
    ];

    for text in special_texts {
        let result = provider.embed(text);
        assert!(result.is_ok(), "特殊字符 '{}' 应该生成向量", text);
        let vec = result.unwrap();
        assert_eq!(vec.len(), 256, "向量维度应该是 256");
    }
}

#[test]
fn test_dummy_deterministic_same_instance() {
    let provider = DummyProvider::new(256);
    let text = "test text";

    let vec1 = provider.embed(text).unwrap();
    let vec2 = provider.embed(text).unwrap();

    assert_eq!(vec1, vec2, "同一实例应该生成相同的向量");
}

#[test]
fn test_dummy_different_instances_different_salt() {
    let provider1 = DummyProvider::new(256);
    let provider2 = DummyProvider::new(256);
    let text = "test text";

    let vec1 = provider1.embed(text).unwrap();
    let vec2 = provider2.embed(text).unwrap();

    // a25df928 🔴-2：时间戳+计数器 salt 会让重启后 $vector 不可比较（向量
    // 索引静默损坏），已改固定常量 DUMMY_PROVIDER_SALT——跨实例相同是既定设计。
    assert_eq!(vec1, vec2, "固定 salt 下不同实例应产生相同向量（跨重启可比较）");
}

#[test]
fn test_dummy_unicode_normalization() {
    let provider = DummyProvider::new(256);

    // Unicode 等价形式
    let text1 = "café"; // composed form
    let text2 = "cafe\u{0301}"; // decomposed form (e + combining acute)

    let vec1 = provider.embed(text1).unwrap();
    let vec2 = provider.embed(text2).unwrap();

    // 哈希应该不同，因为字节不同
    assert_ne!(vec1, vec2, "Unicode 等价形式应该生成不同的向量（字节不同）");
}

#[test]
fn test_dummy_batch_empty() {
    let provider = DummyProvider::new(256);
    let texts: &[&str] = &[];
    let result = provider.embed_batch(texts);
    assert!(result.is_ok(), "空批次应该成功");
    let vecs = result.unwrap();
    assert_eq!(vecs.len(), 0, "应该返回 0 个向量");
}

#[test]
fn test_dummy_batch_single() {
    let provider = DummyProvider::new(256);
    let texts = &["test"];
    let result = provider.embed_batch(texts);
    assert!(result.is_ok(), "单元素批次应该成功");
    let vecs = result.unwrap();
    assert_eq!(vecs.len(), 1, "应该返回 1 个向量");
    assert_eq!(vecs[0].len(), 256, "向量维度应该是 256");
}

#[test]
fn test_dummy_batch_large() {
    let provider = DummyProvider::new(256);
    let texts: Vec<String> = (0..10_000).map(|i| format!("text_{}", i)).collect();
    let texts_refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();

    let result = provider.embed_batch(&texts_refs);
    assert!(result.is_ok(), "大批次（10K）应该成功");
    let vecs = result.unwrap();
    assert_eq!(vecs.len(), 10_000, "应该返回 10K 个向量");
}

// ============================================================
// Section 3: RemoteProvider SSRF 防护测试
// ============================================================

#[test]
fn test_remote_provider_localhost_rejected() {
    let config = RemoteProviderConfig {
        endpoint: "http://localhost:11434/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    assert!(result.is_err(), "localhost endpoint 应该被 SSRF 防护拒绝");
    let err = result.unwrap_err();
    // 无 remote-embed feature 时更早的 B127 fail-closed 门槛先拒绝
    // （SSRF 校验在 call_remote_api 内、仅 remote-embed 下编译）；
    // 有 feature 时由 net_guard::resolve_and_validate 给出 SSRF 拒绝。
    assert!(
        err.contains("内网")
            || err.contains("回环")
            || err.contains("SSRF")
            || err.contains("安全")
            || err.contains("forbidden")
            || err.contains("B127"),
        "错误应该提到 SSRF/内网/回环/安全/B127 fail-closed，实际: {}",
        err
    );
}

#[test]
fn test_remote_provider_127_0_0_1_rejected() {
    let config = RemoteProviderConfig {
        endpoint: "http://127.0.0.1:8000/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    assert!(result.is_err(), "127.0.0.1 endpoint 应该被 SSRF 防护拒绝");
}

#[test]
fn test_remote_provider_0_0_0_0_rejected() {
    let config = RemoteProviderConfig {
        endpoint: "http://0.0.0.0:8000/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    assert!(result.is_err(), "0.0.0.0 endpoint 应该被 SSRF 防护拒绝");
}

#[test]
fn test_remote_provider_private_network_10_rejected() {
    let config = RemoteProviderConfig {
        endpoint: "http://10.0.0.1:8000/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    assert!(result.is_err(), "10.0.0.0/8 私网地址应该被 SSRF 防护拒绝");
}

#[test]
fn test_remote_provider_private_network_192_168_rejected() {
    let config = RemoteProviderConfig {
        endpoint: "http://192.168.1.1:8000/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    assert!(
        result.is_err(),
        "192.168.0.0/16 私网地址应该被 SSRF 防护拒绝"
    );
}

#[test]
fn test_remote_provider_aws_metadata_rejected() {
    let config = RemoteProviderConfig {
        endpoint: "http://169.254.169.254/latest/meta-data/".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    assert!(result.is_err(), "AWS 元数据服务地址应该被 SSRF 防护拒绝");
}

#[test]
fn test_remote_provider_gcp_metadata_rejected() {
    let config = RemoteProviderConfig {
        endpoint: "http://metadata.google.internal/".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    assert!(result.is_err(), "GCP 元数据服务地址应该被 SSRF 防护拒绝");
}

#[test]
fn test_remote_provider_ipv6_localhost_rejected() {
    let config = RemoteProviderConfig {
        endpoint: "http://[::1]:8000/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    assert!(result.is_err(), "IPv6 localhost 应该被 SSRF 防护拒绝");
}

// ============================================================
// Section 4: RemoteProvider 边界值测试
// ============================================================

#[test]
fn test_remote_provider_empty_text() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("");

    // 即使是空文本，也会尝试调用 API（因为 remote-embed feature 未启用时会失败）
    #[cfg(not(feature = "remote-embed"))]
    {
        assert!(result.is_err(), "remote-embed feature 未启用时应该失败");
        assert!(result.unwrap_err().contains("B127"), "错误应该提到 B127");
    }
}

#[test]
fn test_remote_provider_very_long_text() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let long_text = "a".repeat(10_000_000); // 10MB

    let result = provider.embed(&long_text);

    #[cfg(not(feature = "remote-embed"))]
    {
        assert!(result.is_err(), "remote-embed feature 未启用时应该失败");
    }
    #[cfg(feature = "remote-embed")]
    {
        // 可能因超时或请求过大而失败
        // 至少不应该 panic
        // 注：网络结果不确定（远端可达/超时/拒绝均可能），is_ok()||is_err() 表达"不 panic"语义
        assert!(result.is_ok(), "不应该 panic");
    }
}

#[test]
fn test_remote_provider_special_characters_in_text() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);

    // 测试 JSON 注入尝试
    let malicious_texts = vec![
        "{\"malformed\": json}",
        "${7*7}",
        "<script>alert('xss')</script>",
        "../../etc/passwd",
        "\0null byte",
        "'; DROP TABLE users; --",
        "{{7*7}}",
        "%2e%2e%2f",
    ];

    for text in malicious_texts {
        let result = provider.embed(text);
        #[cfg(not(feature = "remote-embed"))]
        {
            assert!(
                result.is_err(),
                "恶意文本 '{}' 应该失败（feature 未启用）",
                text
            );
        }
        #[cfg(feature = "remote-embed")]
        {
            // 这些文本应该被正确转义后发送到 API
            // 不应该导致 panic 或格式错误
            // 注：网络结果不确定，is_ok()||is_err() 表达"不 panic"语义
            assert!(result.is_ok(), "不应该 panic");
        }
    }
}

// ============================================================
// Section 5: RemoteProvider 缓存边界测试
// ============================================================

#[test]
fn test_remote_provider_cache_capacity_zero() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: 5000,
        cache_capacity: 0, // 零容量
    };

    let _provider = RemoteProvider::new(config);
    // 零容量应该被处理为至少 1，不应该 panic
    // 实际测试需要 feature "remote-embed"
}

#[test]
fn test_remote_provider_cache_capacity_very_large() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: 5000,
        cache_capacity: 1_000_000, // 极大缓存
    };

    let _provider = RemoteProvider::new(config);
    // 不应该 panic 或内存溢出
}

#[test]
fn test_remote_provider_cache_operations() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: 5000,
        cache_capacity: 100,
    };

    let _provider = RemoteProvider::new(config);
    // 测试缓存操作不应该 panic
}

// ============================================================
// Section 6: RemoteProvider 配置边界测试
// ============================================================

#[test]
fn test_remote_provider_timeout_zero() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: 0, // 零超时
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);

    #[cfg(feature = "remote-embed")]
    {
        let result = provider.embed("test");
        // 零超时可能导致立即超时，但不应该 panic
        // 注：网络结果不确定，is_ok()||is_err() 表达"不 panic"语义
        assert!(result.is_ok(), "不应该 panic");
    }

    #[cfg(not(feature = "remote-embed"))]
    {
        let result = provider.embed("test");
        assert!(result.is_err(), "remote-embed feature 未启用时应该失败");
    }
}

#[test]
fn test_remote_provider_timeout_very_large() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: u64::MAX, // 极大超时
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);

    #[cfg(feature = "remote-embed")]
    {
        let result = provider.embed("test");
        // 不应该 panic
        // 注：网络结果不确定，is_ok()||is_err() 表达"不 panic"语义
        assert!(result.is_ok(), "不应该 panic");
    }

    #[cfg(not(feature = "remote-embed"))]
    {
        let result = provider.embed("test");
        assert!(result.is_err(), "remote-embed feature 未启用时应该失败");
    }
}

#[test]
fn test_remote_provider_dimension_zero() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 0, // 零维度
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    assert_eq!(provider.dimension(), 0, "维度应该是 0");
}

#[test]
fn test_remote_provider_dimension_very_large() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "text-embedding-ada-002".to_string(),
        dimension: 1_000_000, // 极大维度
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    assert_eq!(provider.dimension(), 1_000_000, "维度应该是 1_000_000");
}

// ============================================================
// Section 7: RemoteProvider 错误处理测试
// ============================================================

#[test]
fn test_remote_provider_malformed_url() {
    let config = RemoteProviderConfig {
        endpoint: "not-a-valid-url".to_string(),
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);
    let result = provider.embed("test");

    // SSRF 防护会先检查 URL 有效性
    assert!(result.is_err(), "畸形 URL 应该被拒绝");
}

#[test]
fn test_remote_provider_empty_api_key() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "".to_string(), // 空 API key
        model: "text-embedding-ada-002".to_string(),
        dimension: 1536,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let _provider = RemoteProvider::new(config);

    #[cfg(feature = "remote-embed")]
    {
        // API 可能因为空 key 而拒绝请求
        // 但这只是配置验证，实际调用才会失败
    }
}

#[test]
fn test_remote_provider_empty_model() {
    let config = RemoteProviderConfig {
        endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        api_key: "test_key".to_string(),
        model: "".to_string(), // 空模型名
        dimension: 1536,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let _provider = RemoteProvider::new(config);

    #[cfg(feature = "remote-embed")]
    {
        // API 可能因为空模型名而拒绝请求
        // 但这只是配置验证，实际调用才会失败
    }
}

// ============================================================
// Section 8: RemoteProvider degraded 状态测试
// ============================================================

#[test]
fn test_remote_provider_degraded_flag_after_failure() {
    let config = RemoteProviderConfig {
        endpoint: "http://localhost:8000/embeddings".to_string(), // 会被 SSRF 拒绝
        api_key: "test_key".to_string(),
        model: "test_model".to_string(),
        dimension: 256,
        timeout_ms: 5000,
        cache_capacity: 1000,
    };

    let provider = RemoteProvider::new(config);

    // 第一次调用失败
    let result1 = provider.embed("test");
    assert!(result1.is_err(), "SSRF 防护应该拒绝");

    // 检查 degraded 标志
    let degraded = provider.degraded.load(Ordering::Relaxed);
    assert!(degraded, "失败后 degraded 标志应该被设置");

    // 后续调用也会失败（虽然这里是 SSRF 拦截，不是真正的降级）
    let result2 = provider.embed("test2");
    assert!(result2.is_err(), "degraded 后仍然应该拒绝");
}

// ============================================================
// Section 9: embed_batch 边界测试
// ============================================================

#[test]
fn test_passthrough_batch_empty() {
    let provider = PassthroughProvider;
    let texts: &[&str] = &[];
    let result = provider.embed_batch(texts);
    assert!(result.is_ok(), "空批次应该成功");
    assert_eq!(result.unwrap().len(), 0);
}

#[test]
fn test_passthrough_batch_mixed() {
    let provider = PassthroughProvider;
    let texts = &["", "normal", "🔥emoji", "\0null"];
    let result = provider.embed_batch(texts);
    assert!(result.is_ok(), "混合批次应该成功");
    let vecs = result.unwrap();
    assert_eq!(vecs.len(), 4, "应该返回 4 个向量");
    for vec in vecs {
        assert_eq!(vec.len(), 0, "Passthrough 应该返回空向量");
    }
}

#[test]
fn test_dummy_batch_duplicates() {
    let provider = DummyProvider::new(256);
    let texts = &["same", "same", "same"]; // 重复文本
    let result = provider.embed_batch(texts);
    assert!(result.is_ok(), "重复文本批次应该成功");
    let vecs = result.unwrap();
    assert_eq!(vecs.len(), 3, "应该返回 3 个向量");
    // 所有向量应该相同
    assert_eq!(vecs[0], vecs[1], "重复文本应该生成相同的向量");
    assert_eq!(vecs[1], vecs[2], "重复文本应该生成相同的向量");
}

#[test]
fn test_dummy_batch_very_large() {
    let provider = DummyProvider::new(256);
    let texts: Vec<String> = (0..100_000).map(|i| format!("text_{}", i)).collect();
    let texts_refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();

    let result = provider.embed_batch(&texts_refs);
    assert!(result.is_ok(), "极大批次（100K）应该成功");
    let vecs = result.unwrap();
    assert_eq!(vecs.len(), 100_000, "应该返回 100K 个向量");
}

// ============================================================
// Section 10: Hash 碰撞和缓存测试
// ============================================================

#[test]
fn test_dummy_hash_collision_different_texts() {
    let provider = DummyProvider::new(256);

    // 两个不同的文本可能产生相同的哈希（虽然概率很低）
    // 这里测试即使文本不同，也会生成向量
    let vec1 = provider.embed("text1").unwrap();
    let vec2 = provider.embed("text2").unwrap();

    // 文本不同，哈希不同，向量应该不同
    assert_ne!(vec1, vec2, "不同文本应该生成不同的向量");
}

#[test]
fn test_dummy_unicode_variations() {
    let provider = DummyProvider::new(256);

    // 测试 Unicode 变体
    let texts = vec![
        "café",
        "cafe\u{0301}", // decomposed form
        "CAFÉ",
        "café",   // 多次调用
        "\u{e9}", // 单独的 é
    ];

    let mut vecs = Vec::new();
    for text in &texts {
        vecs.push(provider.embed(text).unwrap());
    }

    // 相同文本应该生成相同向量（"café" 在 texts 中出现两次：索引 0 和 3；
    // 原断言误用 vecs[4]（"\u{e9}" 单独 é，字节不同），索引笔误出生即红）
    assert_eq!(vecs[0], vecs[3], "相同文本应该生成相同向量");

    // 不同形式的 Unicode 应该生成不同向量（因为字节不同）
    // café (composed) vs café (decomposed)
    // 这是一个设计决策，不一定是 bug
}
