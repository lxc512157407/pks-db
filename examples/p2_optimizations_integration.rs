#![allow(dead_code)]
//! P2 长期优化集成示例
//!
//! 展示如何在实际系统中使用速率限制、幂等缓存等P2优化功能

use pks_db::protocol::{
    DsqpRequest, DsqpResponse, IdempotencyCache, IdempotencyCacheConfig,
    RateLimitConfig, RateLimiter,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("🚀 PKS-DB P2 长期优化集成示例\n");

    // 示例1：使用速率限制器保护端点
    demo_rate_limiter();

    // 示例2：使用幂等缓存提升重复请求性能
    demo_idempotency_cache();

    // 示例3：在实际HTTP服务中集成
    demo_http_integration().await?;

    Ok(())
}

/// 速率限制器使用示例
fn demo_rate_limiter() {
    println!("📊 示例1：速率限制器");

    let limiter = RateLimiter::new(RateLimitConfig {
        window_secs: 60,  // 每分钟
        max_requests: 10, // 最多10个请求
        ..Default::default()
    });

    let client_id = "client_ip_192.168.1.100";

    // 模拟请求处理
    for i in 1..=15 {
        if limiter.check(client_id) {
            println!("  ✅ 请求{}: 通过限流检查", i);

            // 处理实际业务逻辑
            simulate_request_processing(i);
        } else {
            println!("  ❌ 请求{}: 超过速率限制", i);
            println!("     建议：客户端应使用指数退避重试");
        }
    }

    let remaining = limiter.remaining_requests(client_id);
    println!("  📈 剩余请求数：{}", remaining);
    println!();
}

/// 幂等缓存使用示例
fn demo_idempotency_cache() {
    println!("💾 示例2：幂等键缓存");

    let cache = IdempotencyCache::new(IdempotencyCacheConfig {
        max_capacity: 100,
        ttl_secs: 3600, // 1小时TTL
    });

    let idempotency_key = "order_payment_12345";

    // 第一次请求 - 执行实际处理
    let result1 = cache.get_or_compute(idempotency_key, || {
        println!("  ⏳ 缓存未命中，执行实际支付处理");

        // 模拟耗时操作（如数据库事务）
        std::thread::sleep(std::time::Duration::from_millis(100));

        let mut row = HashMap::new();
        row.insert("order_id".to_string(), json!("12345"));
        row.insert("status".to_string(), json!("paid"));
        DsqpResponse {
            status: "success".to_string(),
            data: vec![row],
            ..Default::default()
        }
    });

    println!("  第一次结果: {} 个订单", result1.data.len());

    // 第二次相同请求 - 从缓存返回
    let result2 = cache.get_or_compute(idempotency_key, || {
        println!("  ❌ 这不应该执行 - 缓存应该命中");
        DsqpResponse {
            status: "error".to_string(),
            ..Default::default()
        }
    });

    println!("  第二次结果: {} 个订单 (从缓存返回)", result2.data.len());

    let (entries, _) = cache.stats();
    println!("  📊 缓存统计: {} 个条目", entries);
    println!();
}

/// HTTP服务集成示例
async fn demo_http_integration() -> Result<(), Box<dyn std::error::Error>> {
    println!("🌐 示例3：HTTP服务集成");

    // 创建全局的速率限制器和幂等缓存
    let rate_limiter = Arc::new(RateLimiter::with_defaults());
    let idempotency_cache = Arc::new(IdempotencyCache::with_defaults());

    // 模拟HTTP请求处理
    let client_ip = "203.0.113.42";
    let idempotency_key = Some("request_unique_key_xyz".to_string());

    // 步骤1：速率限制检查
    if !rate_limiter.check(client_ip) {
        println!("  ⚠️  超过速率限制，返回429状态码");
        return Ok(());
    }

    // 步骤2：幂等性检查
    if let Some(key) = idempotency_key {
        let result = idempotency_cache.get_or_compute(&key, || {
            println!("  ⏳ 执行实际的数据库操作");

            // 模拟数据库查询
            simulate_database_query()
        });

        println!("  ✅ 返回响应：{} 行", result.data.len());
        return Ok(());
    }

    // 步骤3：处理普通请求
    println!("  🔄 处理普通请求");
    Ok(())
}

/// 模拟请求处理
fn simulate_request_processing(request_num: u32) {
    // 模拟轻量级操作
    let _ = format!("处理请求{}", request_num);
}

/// 模拟数据库查询
fn simulate_database_query() -> DsqpResponse {
    std::thread::sleep(std::time::Duration::from_millis(50));

    let mut row1 = HashMap::new();
    row1.insert("id".to_string(), json!(1));
    row1.insert("name".to_string(), json!("Alice"));
    let mut row2 = HashMap::new();
    row2.insert("id".to_string(), json!(2));
    row2.insert("name".to_string(), json!("Bob"));

    DsqpResponse {
        status: "success".to_string(),
        data: vec![row1, row2],
        ..Default::default()
    }
}

/// 完整的生产级示例
struct ProductionServer {
    rate_limiter: Arc<RateLimiter>,
    idempotency_cache: Arc<IdempotencyCache>,
}

impl ProductionServer {
    fn new() -> Self {
        Self {
            rate_limiter: Arc::new(RateLimiter::new(RateLimitConfig {
                window_secs: 60,
                max_requests: 1000,
                ..Default::default()
            })),
            idempotency_cache: Arc::new(IdempotencyCache::new(IdempotencyCacheConfig {
                max_capacity: 10000,
                ttl_secs: 24 * 60 * 60, // 24小时
            })),
        }
    }

    async fn handle_request(&self, client_ip: &str, request: DsqpRequest) -> DsqpResponse {
        // 1. 速率限制检查
        if !self.rate_limiter.check(client_ip) {
            return DsqpResponse {
                status: "error".to_string(),
                error: Some("Rate limit exceeded".to_string()),
                ..Default::default()
            };
        }

        // 2. 幂等性检查
        if let Some(key) = &request.idempotency_key {
            let req = request.clone();
            return self
                .idempotency_cache
                .get_or_compute(key, move || self.execute_request(req));
        }

        // 3. 执行请求
        self.execute_request(request)
    }

    fn execute_request(&self, request: DsqpRequest) -> DsqpResponse {
        // 这里调用实际的业务逻辑
        println!("  🔧 执行操作: {}", request.operation);

        DsqpResponse {
            status: "success".to_string(),
            data: vec![],
            ..Default::default()
        }
    }

    // 定期清理过期数据
    fn cleanup_routine(&self) {
        self.rate_limiter.cleanup_expired_clients();
        let (entries, _) = self.idempotency_cache.stats();
        println!("  🧹 缓存清理完成，当前 {} 个条目", entries);
    }
}
