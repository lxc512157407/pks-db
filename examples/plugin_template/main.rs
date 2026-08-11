// ─────────────────────────────────────────────────────────────────────────────
// PKS-DB 插件模板：RateLimitHook（令牌桶限流）
//
// 本示例演示如何开发第三方 PksHook 插件并注册到 HookRegistry：
//   1. 实现 PksHook trait（override before_gate 限流检查）
//   2. 用 HookRegistry::new().with(...) 注册
//   3. 用 HookCtx::request 构造上下文并触发
//
// 运行方式：
//   cargo run --example plugin_template
// ─────────────────────────────────────────────────────────────────────────────

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use pks_db::hooks::{GateAction, HookCtx, HookRegistry, PksHook};
use pks_db::storage::wal::WalOpType;

// ── 插件实现：RateLimitHook ──────────────────────────────────────────────────
//
// 每个 principal 独立令牌桶：
//   - capacity：桶容量（最大突发请求数）
//   - refill_per_sec：每秒补充令牌数（稳态速率）
//   - 令牌不足时 before_gate 返回 ShortCircuit(Err(...))
//
// 设计要点：
//   - 无共享全局状态：每个 RateLimitHook 实例独立，可多租户多实例并存
//   - 关键路径只做原子操作：before_gate 内 fetch_sub 单次 CAS
//   - after_gate 稳态补充（不阻断请求，仅记账/补充）

pub struct RateLimitHook {
    name: &'static str,
    capacity: u64,
    refill_per_sec: u64,
    // per-principal 令牌桶：tokens = 当前令牌数，last = 上次补充时间戳(秒)
    buckets: parking_lot::RwLock<HashMap<String, (AtomicU64, AtomicU64)>>,
}

impl RateLimitHook {
    pub fn new(name: &'static str, capacity: u64, refill_per_sec: u64) -> Arc<Self> {
        Arc::new(Self {
            name,
            capacity,
            refill_per_sec,
            buckets: parking_lot::RwLock::new(HashMap::new()),
        })
    }

    /// 读取当前令牌数（不修改状态）
    #[allow(dead_code)]
    fn tokens_snapshot(&self, principal_id: &str, now_secs: u64) -> (u64, u64) {
        let buckets = self.buckets.read();
        match buckets.get(principal_id) {
            Some((tokens, last)) => {
                let mut t = tokens.load(Ordering::Relaxed);
                let l = last.load(Ordering::Relaxed);
                // 懒补充：读时按 elapsed 补充
                if now_secs > l {
                    let elapsed = now_secs - l;
                    let refill = self.refill_per_sec.saturating_mul(elapsed);
                    t = (t + refill).min(self.capacity);
                }
                (t, l)
            }
            None => (self.capacity, now_secs), // 新 principal：满桶
        }
    }

    /// 原子消耗一个令牌（fetch_sub），返回是否成功
    fn try_consume(&self, principal_id: &str, now_secs: u64) -> bool {
        let buckets = self.buckets.read();
        if let Some((tokens, last)) = buckets.get(principal_id) {
            let mut l = last.load(Ordering::Relaxed);
            if now_secs > l {
                // 先补充 last（CAS 避免并发覆盖）
                let elapsed = now_secs - l;
                let refill = self.refill_per_sec.saturating_mul(elapsed);
                loop {
                    let current_tokens = tokens.load(Ordering::Relaxed);
                    let new_tokens = (current_tokens + refill).min(self.capacity);
                    match last.compare_exchange(l, now_secs, Ordering::Relaxed, Ordering::Relaxed) {
                        Ok(_) => {
                            tokens.store(new_tokens, Ordering::Relaxed);
                            break;
                        }
                        Err(actual) => l = actual,
                    }
                }
            }
            // 再消耗
            let mut current = tokens.load(Ordering::Relaxed);
            loop {
                if current == 0 {
                    return false;
                }
                match tokens.compare_exchange(current, current - 1, Ordering::Relaxed, Ordering::Relaxed) {
                    Ok(_) => return true,
                    Err(actual) => current = actual,
                }
            }
        } else {
            // 新 principal：初始化满桶并消耗 1
            drop(buckets);
            let mut buckets = self.buckets.write();
            let entry = buckets.entry(principal_id.to_string()).or_insert((
                AtomicU64::new(self.capacity),
                AtomicU64::new(now_secs),
            ));
            entry.0.store(self.capacity - 1, Ordering::Relaxed);
            entry.1.store(now_secs, Ordering::Relaxed);
            true
        }
    }
}

impl PksHook for RateLimitHook {
    fn name(&self) -> &'static str {
        self.name
    }

    /// 闸门前：令牌桶检查，不足则 ShortCircuit 拒绝
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        let principal_id = ctx
            .principal
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| "anonymous".to_string());

        let now = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        if self.try_consume(&principal_id, now) {
            GateAction::Continue
        } else {
            eprintln!(
                "[{}] 限流拒绝: principal={}, table={}, op={:?}",
                self.name, principal_id, ctx.table, ctx.op_type
            );
            GateAction::ShortCircuit(Err(pks_db::error::PksError::Internal(format!(
                "Rate limit exceeded for principal '{}' (capacity={}, rate={}/s)",
                principal_id, self.capacity, self.refill_per_sec
            ))))
        }
    }

    /// 闸门后：稳态补充（不阻断，仅维护令牌桶水位）
    fn after_gate(&self, ctx: &HookCtx) {
        let _principal_id = ctx
            .principal
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| "anonymous".to_string());

        // 稳态补充已在 try_consume 的懒更新中处理
        // 此处可扩展为计费/监控打点
        let _now = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
    }
}

// ── 演示主流程 ──────────────────────────────────────────────────────────────

fn print_separator(title: &str) {
    println!("\n┌─ {} ─────────────────────────────────────────────────────", title);
}

fn main() {
    println!("╔═══════════════════════════════════════════════════════════════╗");
    println!("║     PKS-DB 插件模板演示：RateLimitHook（令牌桶限流）        ║");
    println!("║     展示第三方如何实现 PksHook 并注册到 HookRegistry       ║");
    println!("╚═══════════════════════════════════════════════════════════════╝");

    // 1. 构造 HookRegistry 并注册插件
    let registry = HookRegistry::new();
    let rate_hook = RateLimitHook::new("demo-rate-limit", 3, 1); // 容量 3，每秒补 1 个
    registry.register(rate_hook);

    println!("\n📦 HookRegistry 初始化完成");
    println!("   - 注册钩子: demo-rate-limit");
    println!("   - 容量: 3 令牌,  replenish: 1 令牌/秒");
    println!("   - 当前钩子数: {}", registry.len());

    // 2. 构造测试上下文（模拟 5 次连续写操作）
    let admin = pks_db::auth::Principal::super_admin("alice");
    let table = "sensitive_data";
    let key = 42i64;

    print_separator("模拟写操作（同一 principal 连续 5 次）");
    for i in 1..=5 {
        let ctx = HookCtx::request(WalOpType::Insert, table, key);
        let mut ctx = ctx;
        // 在实际框架中，principal 通过 task-local 注入；
        // 这里为了演示，直接设置 ctx.principal（生产代码应使用 principal_context::scope）
        ctx.principal = Some(Arc::new(admin.clone()));

        let result = registry.run_before_gate(&ctx);
        match result {
            None => {
                // ShortCircuit 未触发，调用 after_gate
                registry.run_after_gate(&ctx);
                println!("   ✅ 请求 #{} 放行 (table={}, key={})", i, table, key);
            }
            Some(Err(e)) => {
                println!("   ❌ 请求 #{} 被限流拒绝: {}", i, e);
                // 被拒的请求不消耗令牌，也不触发 after_gate
            }
            Some(Ok(())) => {
                println!("   ⚠️  请求 #{} after_gate (不常见)", i);
                registry.run_after_gate(&ctx);
            }
        }
    }

    // 3. 演示限流恢复（等待 1 秒后重试）
    print_separator("等待 1 秒让令牌桶补充");
    println!("   💤 休眠 1.2 秒...");
    std::thread::sleep(Duration::from_millis(1200));

    let ctx = HookCtx::request(WalOpType::Insert, table, key);
    let mut ctx = ctx;
    ctx.principal = Some(Arc::new(admin.clone()));

    let result = registry.run_before_gate(&ctx);
    match result {
        None => {
            registry.run_after_gate(&ctx);
            println!("   ✅ 限流恢复后请求放行");
        }
        Some(Err(e)) => {
            println!("   ❌ 仍然被拒绝: {}", e);
        }
        _ => {}
    }

    // 4. 演示不同 principal 独立计数
    print_separator("不同 principal 独立限流（bob fresh）");
    let bob = pks_db::auth::Principal::super_admin("bob");
    for i in 1..=3 {
        let ctx = HookCtx::request(WalOpType::Update, table, key + i);
        let mut ctx = ctx;
        ctx.principal = Some(Arc::new(bob.clone()));

        let result = registry.run_before_gate(&ctx);
        match result {
            None => {
                registry.run_after_gate(&ctx);
                println!("   ✅ bob 请求 #{} 放行", i);
            }
            Some(Err(e)) => {
                println!("   ❌ bob 请求 #{} 被限流: {}", i, e);
            }
            _ => {}
        }
    }

    // 5. 总结
    println!("\n═══════════════════════════════════════════════════════════════");
    println!("🎯 插件模板演示完成");
    println!();
    println!("   关键 takeaways：");
    println!("   1. 实现 PksHook trait → override 关心的挂载点（默认 noop）");
    println!("   2. HookRegistry::new().with(Arc::new(MyHook)) 注册");
    println!("   3. before_gate 返回 ShortCircuit(Err) = 拒绝，不进 WAL");
    println!("   4. after_gate 用于稳态补充/记账（不阻断请求）");
    println!("   5. 每个 principal 独立令牌桶，互不影响");
    println!();
    println!("   对比 PostgreSQL 扩展：");
    println!("   - PostgreSQL: 需 CREATE EXTENSION + C ABI + superuser");
    println!("   - PKS-DB:   纯 Rust trait 实现，编译期检查，零 SQL 仪式");
}
