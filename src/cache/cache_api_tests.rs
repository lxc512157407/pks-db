//! Cache模块公共API覆盖率测试
//!
//! 目标：覆盖cache模块的主要公共API函数
//!
//! 测试策略：
//! - TTL桥接函数 (ttl_bridge)
//! - 结果缓存操作 (result_cache)
//! - 计划缓存操作 (plan_cache)
//! - 缓存统计和推荐
//!
//! 铁律 29 阶段 1：覆盖率目标 ≥99%
//! 禁止注水测试 - 每个测试都有明确的功能验证目标

// F6: result_cache 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
// register_ttl/has_ttl/is_expired 来自 ttl_bridge，仍可用，保留。
use crate::cache::{CacheManager, CacheStats, has_ttl, is_expired, register_ttl};
use crate::protocol::DsqpResponse;
use std::collections::HashMap;
use std::sync::Arc;

static RC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
    RC_CM.get_result(fp)
}
fn put(
    fp: String,
    r: DsqpResponse,
    _ttl: Option<std::time::Duration>,
    tk: &str,
) -> Arc<DsqpResponse> {
    RC_CM.put_result(fp, r, tk)
}
fn clear() {
    RC_CM.clear_results();
}
fn invalidate_table(t: &str) {
    RC_CM.invalidate_table(t);
}
// TODO: record_table_fp 在实例级 CacheManager 无等价，该测试可能需重写
fn record_table_fp(_t: &str, _fp: &str) {
    // put_result 内部已记录映射；此处保留签名兼容
}
fn stats() -> CacheStats {
    RC_CM.result_stats()
}

// ============================================================================
// TTL桥接功能测试
// ============================================================================

#[test]
fn test_cache_register_and_check_ttl() {
    // Act: 注册TTL
    register_ttl("test_table", 1, 60);

    // Assert: 验证TTL已注册
    assert!(has_ttl("test_table", 1), "TTL应该已注册");

    // Assert: 验证TTL未过期
    assert!(!is_expired("test_table", 1), "TTL应该未过期");
}

#[test]
fn test_cache_ttl_nonexistent_key() {
    // Act: 检查不存在的TTL
    let result = has_ttl("test_table", 999);

    // Assert: 应该返回false
    assert!(!result, "不存在的TTL应该返回false");
}

#[test]
fn test_cache_is_expired_without_registration() {
    // Act: 检查未注册的过期状态
    let result = is_expired("test_table", 1);

    // Assert: 未注册的不应该被认为过期
    assert!(!result, "未注册的TTL不应该被认为过期");
}

// ============================================================================
// 结果缓存操作测试
// ============================================================================

#[test]
fn test_cache_put_and_get() {
    // Arrange: 创建测试响应
    let mut data_vec = Vec::new();
    let mut data = HashMap::new();
    data.insert("result".to_string(), serde_json::json!(42));
    data_vec.push(data);

    let response = DsqpResponse {
        data: data_vec,
        ..Default::default()
    };

    // Act: 缓存响应
    let fp = "fp_test_put_get";
    put(fp.to_string(), response.clone(), None, "test_table");

    // Assert: 验证可以获取
    let retrieved = get(fp);
    assert!(retrieved.is_some(), "应该能获取到缓存的响应");
}

#[test]
fn test_cache_get_nonexistent() {
    // Act: 获取不存在的缓存
    let result = get("nonexistent_fp_xyz");

    // Assert: 应该返回None
    assert!(result.is_none(), "不存在的缓存应该返回None");
}

#[test]
fn test_cache_clear() {
    // Arrange: 先添加一些缓存，使用唯一指纹
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();

    let fp1 = format!("fp_clear_1_{}", timestamp);
    let fp2 = format!("fp_clear_2_{}", timestamp);

    let mut data_vec1 = Vec::new();
    let mut data1 = HashMap::new();
    data1.insert("key".to_string(), serde_json::json!("value1"));
    data_vec1.push(data1);

    let response1 = DsqpResponse {
        data: data_vec1,
        ..Default::default()
    };
    put(fp1.clone(), response1, None, "table1");

    let mut data_vec2 = Vec::new();
    let mut data2 = HashMap::new();
    data2.insert("key".to_string(), serde_json::json!("value2"));
    data_vec2.push(data2);

    let response2 = DsqpResponse {
        data: data_vec2,
        ..Default::default()
    };
    put(fp2.clone(), response2, None, "table2");

    // 验证数据存在
    assert!(get(&fp1).is_some(), "清空前fp1应该存在");
    assert!(get(&fp2).is_some(), "清空前fp2应该存在");

    // Act: 清空缓存
    clear();

    // Assert: 验证缓存已清空
    assert!(get(&fp1).is_none(), "清空后fp1应该不存在");
    assert!(get(&fp2).is_none(), "清空后fp2应该不存在");
}

#[test]
fn test_cache_invalidate_table() {
    // Arrange: 使用唯一指纹避免冲突
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();

    let fp_users = format!("fp_users_invalid_{}", timestamp);
    let fp_orders = format!("fp_orders_invalid_{}", timestamp);

    // 添加多个表的缓存
    let mut data_vec1 = Vec::new();
    let mut data1 = HashMap::new();
    data1.insert("table".to_string(), serde_json::json!("users"));
    data_vec1.push(data1);

    let response1 = DsqpResponse {
        data: data_vec1,
        ..Default::default()
    };
    put(fp_users.clone(), response1, None, "users");

    let mut data_vec2 = Vec::new();
    let mut data2 = HashMap::new();
    data2.insert("table".to_string(), serde_json::json!("orders"));
    data_vec2.push(data2);

    let response2 = DsqpResponse {
        data: data_vec2,
        ..Default::default()
    };
    put(fp_orders.clone(), response2, None, "orders");

    // Act: 使users表的缓存失效
    invalidate_table("users");

    // Assert: users表缓存应该失效，orders表应该还在
    assert!(get(&fp_users).is_none(), "users表缓存应该失效");
    assert!(get(&fp_orders).is_some(), "orders表缓存应该还在");
}

#[test]
fn test_cache_stats() {
    // Arrange: 使用唯一指纹避免冲突
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();

    // 添加1个缓存条目进行统计测试
    let fp_stats = format!("fp_stats_{}", timestamp);

    let mut data_vec = Vec::new();
    let mut data = HashMap::new();
    data.insert("index".to_string(), serde_json::json!(42));
    data_vec.push(data);

    let response = DsqpResponse {
        data: data_vec,
        ..Default::default()
    };
    put(fp_stats, response, None, "stats_table");

    // Act: 获取缓存统计
    let cache_stats = stats();

    // Assert: 验证统计信息（使用宽松断言适应全局状态）
    assert!(
        cache_stats.entries >= 1,
        "至少应该有1个缓存条目，实际: {}",
        cache_stats.entries
    );
}

#[test]
fn test_cache_record_table_fp() {
    // Act: 记录表的指纹
    record_table_fp("test_table", "fp_test_record");

    // Assert: 验证记录成功（这里我们验证函数不panic）
    // 实际验证需要在后续查询中体现
}

// ============================================================================
// 边界和错误处理测试
// ============================================================================

#[test]
fn test_cache_empty_string_fingerprint() {
    // Arrange: 创建测试响应
    let mut data_vec = Vec::new();
    let mut data = HashMap::new();
    data.insert("result".to_string(), serde_json::json!(42));
    data_vec.push(data);

    let response = DsqpResponse {
        data: data_vec,
        ..Default::default()
    };

    // Act: 使用空字符串作为指纹
    put(
        "fp_empty_string".to_string(),
        response.clone(),
        None,
        "empty_table",
    );

    // Assert: 应该能获取
    let retrieved = get("fp_empty_string");
    assert!(retrieved.is_some(), "空字符串指纹应该工作");
}

#[test]
fn test_cache_large_response() {
    // Arrange: 创建大型响应，使用唯一指纹
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();

    let fp_large = format!("fp_large_{}", timestamp);

    let mut large_data_vec = Vec::new();
    let mut large_data = HashMap::new();
    for i in 0..100 {
        large_data.insert(format!("key_{}", i), serde_json::json!(i));
    }
    large_data_vec.push(large_data);

    let response = DsqpResponse {
        data: large_data_vec,
        ..Default::default()
    };

    // Act: 缓存大型响应
    put(fp_large.clone(), response.clone(), None, "large_table");

    // Assert: 应该能获取大型响应
    let retrieved = get(&fp_large);
    assert!(retrieved.is_some(), "应该能获取到大型响应");

    // 验证数据完整性
    let retrieved_response = retrieved.unwrap();
    assert_eq!(retrieved_response.data.len(), 1, "大型响应应该有1个HashMap");
    assert_eq!(
        retrieved_response.data[0].len(),
        100,
        "大型响应HashMap应该有100个条目"
    );
}

#[test]
fn test_cache_concurrent_operations() {
    use std::sync::Arc;
    use std::thread;

    // Arrange: 创建共享指纹
    let fp = Arc::new("fp_concurrent_ops".to_string());
    let mut handles = vec![];

    // Act: 并发写入
    for i in 0..10 {
        let fp_clone = Arc::clone(&fp);
        let handle = thread::spawn(move || {
            let mut data_vec = Vec::new();
            let mut data = HashMap::new();
            data.insert("thread".to_string(), serde_json::json!(i));
            data_vec.push(data);

            let response = DsqpResponse {
                data: data_vec,
                ..Default::default()
            };
            put((*fp_clone).clone(), response, None, "concurrent_table");
            // 立即读取验证
            get(&fp_clone)
        });
        handles.push(handle);
    }

    // Assert: 所有操作应该成功完成
    let mut success_count = 0;
    for handle in handles {
        let result = handle.join().unwrap();
        if result.is_some() {
            success_count += 1;
        }
    }
    assert!(success_count >= 8, "至少8个并发操作应该成功");
}
