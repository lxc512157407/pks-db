#[cfg(test)]
mod idempotency_cache_tests {
    use crate::DsqpResponse;
    use crate::idempotency_cache::{IdempotencyCache, IdempotencyCacheConfig};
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
                    .map(|v| v.as_object().unwrap().clone().into_iter().collect())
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
                    .map(|v| v.as_object().unwrap().clone().into_iter().collect())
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
                    .map(|v| v.as_object().unwrap().clone().into_iter().collect())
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
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
                .collect(),
            ..Default::default()
        });

        let result2 = cache.get_or_compute("key_b", || DsqpResponse {
            status: "success".to_string(),
            data: vec![json!({"source": "b"})]
                .into_iter()
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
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
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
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
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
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
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
                .collect(),
            ..Default::default()
        });

        assert_eq!(result1.data[0].get("config").unwrap(), &json!("test"));

        // 立即再次调用应该命中缓存
        let result2 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![json!({"config": "should_not"})]
                .into_iter()
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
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
                cache_clone.get_or_compute(&key, || DsqpResponse {
                    status: "success".to_string(),
                    data: vec![json!({"thread": i})]
                        .into_iter()
                        .map(|v| v.as_object().unwrap().clone().into_iter().collect())
                        .collect(),
                    ..Default::default()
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


    // ────────────────── 并发去重核心面（dispatch.rs 生产路径对齐）──────────────────

    /// check_or_reserve 三态生命周期：Miss（插入 sentinel）→ Pending（同 key 第二请求）→ finalize 后 Hit
    #[test]
    fn check_or_reserve_three_states_lifecycle() {
        let cache = IdempotencyCache::with_defaults();

        // Miss：首次未命中，sentinel 已插入
        match cache.check_or_reserve("lifecycle") {
            crate::IdempotencyHit::Miss => {}
            _ => panic!("首次应 Miss"),
        }
        // Pending：同 key 并发第二请求命中 sentinel
        match cache.check_or_reserve("lifecycle") {
            crate::IdempotencyHit::Pending => {}
            _ => panic!("sentinel 在位时应 Pending"),
        }
        // finalize 替换 sentinel 为真实响应
        cache.finalize("lifecycle", &DsqpResponse {
            status: "success".into(),
            data: vec![json!({"n": 1}).as_object().unwrap().clone().into_iter().collect()],
            ..Default::default()
        });
        // Hit：后续请求直接命中缓存响应
        match cache.check_or_reserve("lifecycle") {
            crate::IdempotencyHit::Hit(resp) => assert_eq!(resp.status, "success"),
            _ => panic!("finalize 后应 Hit"),
        }
    }

    /// remove_pending：sentinel 状态下移除；已完成条目不受影响（只清 Pending）
    #[test]
    fn remove_pending_only_removes_sentinel() {
        let cache = IdempotencyCache::with_defaults();

        // Pending key：remove_pending 生效
        cache.check_or_reserve("pending_key"); // → Miss + sentinel
        cache.remove_pending("pending_key");
        // 再查应重新 Miss（sentinel 已清）
        match cache.check_or_reserve("pending_key") {
            crate::IdempotencyHit::Miss => {}
            _ => panic!("remove_pending 后应重新 Miss"),
        }

        // Completed key：remove_pending 不动已完成条目
        cache.finalize("done_key", &DsqpResponse {
            status: "success".into(),
            ..Default::default()
        });
        cache.remove_pending("done_key");
        match cache.check_or_reserve("done_key") {
            crate::IdempotencyHit::Hit(_) => {}
            _ => panic!("remove_pending 不应清除已完成条目"),
        }
    }

    /// IdempotencySentinelGuard RAII：drop 未 mark_cleaned → 清 sentinel；mark_cleaned → 保留
    #[test]
    fn sentinel_guard_raii_semantics() {
        use crate::idempotency_cache::IdempotencySentinelGuard;

        // 未 mark_cleaned：drop 时清 sentinel
        {
            let cache = IdempotencyCache::with_defaults();
            cache.check_or_reserve("raii_key"); // Miss + sentinel
            {
                let mut g = IdempotencySentinelGuard::new(&cache, Some("raii_key"));
                g.mark_cleaned(); // finalize 已接管，drop 不清
            }
            match cache.check_or_reserve("raii_key") {
                crate::IdempotencyHit::Pending => {} // sentinel 仍在
                _ => panic!("mark_cleaned 后 drop 不应清 sentinel"),
            }
        }
        {
            let cache = IdempotencyCache::with_defaults();
            cache.check_or_reserve("raii_key2"); // Miss + sentinel
            {
                let _g = IdempotencySentinelGuard::new(&cache, Some("raii_key2"));
                // 不 mark_cleaned——模拟错误路径
            }
            match cache.check_or_reserve("raii_key2") {
                crate::IdempotencyHit::Miss => {} // drop 已清，重新可执行
                crate::IdempotencyHit::Pending => panic!("未 mark_cleaned 的 drop 应清 sentinel"),
                crate::IdempotencyHit::Hit(_) => panic!("不应 Hit"),
            }
        }

        // key=None：drop 无操作不 panic
        {
            let cache = IdempotencyCache::with_defaults();
            let _g = IdempotencySentinelGuard::new(&cache, None);
        }
    }

    /// insert 只缓存 success：error 响应 insert 后仍 Miss（保守不缓存错误）
    #[test]
    fn insert_error_response_not_cached() {
        let cache = IdempotencyCache::with_defaults();
        cache.insert("err_key", &DsqpResponse {
            status: "error".into(),
            error: Some("boom".into()),
            ..Default::default()
        });
        match cache.check_or_reserve("err_key") {
            crate::IdempotencyHit::Miss => {} // 未缓存
            _ => panic!("insert error 响应不应入缓存"),
        }
        // success 响应 insert 后可命中
        cache.insert("ok_key", &DsqpResponse {
            status: "success".into(),
            ..Default::default()
        });
        match cache.check_or_reserve("ok_key") {
            crate::IdempotencyHit::Hit(_) => {}
            _ => panic!("insert success 响应应可命中"),
        }
    }

    /// finalize 覆盖语义：同 key 二次 finalize 以最后为准
    #[test]
    fn finalize_last_write_wins() {
        let cache = IdempotencyCache::with_defaults();
        cache.finalize("k", &DsqpResponse {
            status: "success".into(),
            data: vec![json!({"v": 1}).as_object().unwrap().clone().into_iter().collect()],
            ..Default::default()
        });
        cache.finalize("k", &DsqpResponse {
            status: "success".into(),
            data: vec![json!({"v": 2}).as_object().unwrap().clone().into_iter().collect()],
            ..Default::default()
        });
        match cache.check_or_reserve("k") {
            crate::IdempotencyHit::Hit(resp) => {
                assert_eq!(resp.data[0].get("v"), Some(&json!(2)), "二次 finalize 后为准")
            }
            _ => panic!("应 Hit"),
        }
    }

    /// invalidate 后回到 Miss（可重新执行）
    #[test]
    fn invalidate_returns_to_miss() {
        let cache = IdempotencyCache::with_defaults();
        cache.finalize("inv", &DsqpResponse { status: "success".into(), ..Default::default() });
        cache.invalidate("inv");
        match cache.check_or_reserve("inv") {
            crate::IdempotencyHit::Miss => {}
            _ => panic!("invalidate 后应 Miss"),
        }
    }
}

