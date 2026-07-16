#[cfg(test)]
mod idempotency_cache_tests {
    use crate::protocol::DsqpResponse;
    use crate::protocol::idempotency_cache::{IdempotencyCache, IdempotencyCacheConfig};
    use serde_json::json;

    #[test]
    fn test_basic_cache_hit() {
        let cache = IdempotencyCache::with_defaults();
        let key = "idempotency_key_123";

        // 第一次调用应该执行计算并缓存
        let call_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let result1 = cache.get_or_compute(key, || {
            call_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            DsqpResponse {
                status: "success".to_string(),
                data: vec![json!({"data": "first"})]
                    .into_iter()
                    .map(|v| {
                        v.as_object()
                            .unwrap()
                            .clone()
                            .into_iter()
                            .map(|(k, v)| (k, v))
                            .collect()
                    })
                    .collect(),
                ..Default::default()
            }
        });

        assert_eq!(call_count.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(result1.data[0].get("data").unwrap(), &json!("first"));

        // 第二次调用应该命中缓存，不执行计算
        let result2 = cache.get_or_compute(key, || {
            call_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            DsqpResponse {
                status: "success".to_string(),
                data: vec![json!({"data": "second"})]
                    .into_iter()
                    .map(|v| {
                        v.as_object()
                            .unwrap()
                            .clone()
                            .into_iter()
                            .map(|(k, v)| (k, v))
                            .collect()
                    })
                    .collect(),
                ..Default::default()
            }
        });

        // 验证缓存命中，计算函数没有被调用
        assert_eq!(call_count.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(result2.data[0].get("data").unwrap(), &json!("first")); // 返回缓存的结果
    }

    #[test]
    fn test_failed_response_not_cached() {
        let cache = IdempotencyCache::with_defaults();
        let key = "failed_key";

        // 失败的响应不会被缓存
        let call_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let result1 = cache.get_or_compute(key, || {
            call_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            DsqpResponse {
                status: "error".to_string(),
                error: Some("Operation failed".to_string()),
                ..Default::default()
            }
        });

        assert_eq!(result1.status, "error");
        assert_eq!(call_count.load(std::sync::atomic::Ordering::SeqCst), 1);

        // 第二次调用应该重新计算（失败响应不缓存）
        let result2 = cache.get_or_compute(key, || {
            call_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            DsqpResponse {
                status: "success".to_string(),
                data: vec![json!({"data": "retry_success"})]
                    .into_iter()
                    .map(|v| {
                        v.as_object()
                            .unwrap()
                            .clone()
                            .into_iter()
                            .map(|(k, v)| (k, v))
                            .collect()
                    })
                    .collect(),
                ..Default::default()
            }
        });

        // 验证失败响应没有被缓存
        assert_eq!(call_count.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(result2.status, "success");
    }

    #[test]
    fn test_different_keys_independent() {
        let cache = IdempotencyCache::with_defaults();

        let result1 = cache.get_or_compute("key_a", || DsqpResponse {
            status: "success".to_string(),
            data: vec![json!({"source": "a"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        let result2 = cache.get_or_compute("key_b", || DsqpResponse {
            status: "success".to_string(),
            data: vec![json!({"source": "b"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        // 不同键的结果应该是独立的
        assert_eq!(result1.data[0].get("source").unwrap(), &json!("a"));
        assert_eq!(result2.data[0].get("source").unwrap(), &json!("b"));
    }

    #[test]
    fn test_manual_operations() {
        let cache = IdempotencyCache::with_defaults();
        let key = "manual_test";

        // 手动插入缓存
        let response = DsqpResponse {
            status: "success".to_string(),
            data: vec![json!({"manual": "insert"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        };
        cache.insert(key, &response);

        // 验证可以获取
        let result = cache.get_or_compute(key, || DsqpResponse {
            status: "should_not_reach".to_string(),
            ..Default::default()
        });

        assert_eq!(result.data[0].get("manual").unwrap(), &json!("insert"));

        // 使缓存失效
        cache.invalidate(key);

        // 验证失效后重新计算
        let result2 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![json!({"recomputed": true})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        assert_eq!(result2.data[0].get("recomputed").unwrap(), &json!(true));
    }

    #[test]
    fn test_cache_statistics() {
        let cache = IdempotencyCache::new(IdempotencyCacheConfig {
            max_capacity: 10,
            ttl_secs: 3600,
        });

        // 添加一些缓存条目
        for i in 0..5 {
            cache.insert(
                &format!("stats_key_{}", i),
                &DsqpResponse {
                    status: "success".to_string(),
                    data: vec![],
                    ..Default::default()
                },
            );
        }

        let (entry_count, _) = cache.stats();
        assert_eq!(entry_count, 5);
    }

    #[test]
    fn test_clear_all_cache() {
        let cache = IdempotencyCache::with_defaults();

        // 添加多个条目
        for i in 0..3 {
            cache.insert(
                &format!("clear_key_{}", i),
                &DsqpResponse {
                    status: "success".to_string(),
                    data: vec![],
                    ..Default::default()
                },
            );
        }

        let (count_before, _) = cache.stats();
        assert!(count_before >= 3);

        // 清空所有缓存
        cache.clear();

        let (count_after, _) = cache.stats();
        assert_eq!(count_after, 0);
    }

    #[test]
    fn test_custom_config() {
        let config = IdempotencyCacheConfig {
            max_capacity: 5,
            ttl_secs: 60, // 1分钟TTL
        };
        let cache = IdempotencyCache::new(config);

        let key = "custom_config_test";

        // 第一次调用应该成功
        let result1 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![json!({"config": "test"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        assert_eq!(result1.data[0].get("config").unwrap(), &json!("test"));

        // 立即再次调用应该命中缓存
        let result2 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![json!({"config": "should_not"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        assert_eq!(result2.data[0].get("config").unwrap(), &json!("test"));
    }

    #[test]
    fn test_concurrent_cache_access() {
        use std::sync::Arc;
        use std::thread;

        let cache = Arc::new(IdempotencyCache::with_defaults());
        let mut handles = vec![];

        // 模拟并发访问
        for i in 0..10 {
            let cache_clone = cache.clone();
            let handle = thread::spawn(move || {
                let key = format!("concurrent_{}", i % 3); // 使用3个不同的键
                cache_clone.get_or_compute(&key, || {
                    DsqpResponse {
                        status: "success".to_string(),
                        data: vec![json!({"thread": i})]
                            .into_iter()
                            .map(|v| {
                                v.as_object()
                                    .unwrap()
                                    .clone()
                                    .into_iter()
                                    .map(|(k, v)| (k, v))
                                    .collect()
                            })
                            .collect(),
                        ..Default::default()
                    }
                })
            });
            handles.push(handle);
        }

        // 等待所有线程完成
        for handle in handles {
            let _ = handle.join();
        }

        // 验证缓存中有条目
        let (entry_count, _) = cache.stats();
        assert!(entry_count > 0, "缓存应该有条目");
        assert!(entry_count <= 3, "最多应该有3个不同的键");
    }
}
