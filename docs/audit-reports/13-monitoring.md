# 13-monitoring 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/monitoring/`（6 生产文件 / 1205 行：mod.rs, api.rs, histogram.rs, logger.rs, metrics.rs, tracer.rs）
> 审计方法：Explore 子代理逐文件全覆盖 + 主审计人对「死代码」声明亲自 grep 核验（遵循「先验证再断言」）

---

## ⚠️ 框架性发现：整个模块是未完成功能（built-but-not-wired）

**这是本报告最重要的结论，先于所有逐文件发现。**

**核验证据**（主审计人 grep 确认）：
1. `lib.rs:45` 声明 `pub mod monitoring;` → 模块**被编译**（非 cfg 排除）
2. grep `crate::monitoring` 在 `src/monitoring/` **之外**的生产代码 → **仅 0 条真实引用**：
   - `monitoring/api.rs:5` 和 `monitoring/metrics.rs:5` 是模块内部引用（不算外部）
   - `mcp/admin/system.rs:40` 是**文档注释**引用（非代码）
   - `MonitoringSystem` 构造（`metrics.rs:191`）在 monitoring/ 之外**零命中**
3. `executor/dispatch.rs:82` 和 `dispatch_post.rs:84` 的 `record_query` 是**另一个模块**（`crate::metrics` at lib.rs:43），签名不同（`(success, latency_us)` vs monitoring 的 `(query_type, success, latency_us)`）—— 子代理已确认是误报

**结论**：monitoring 模块被编译进二进制但**从未被任何运行时路径实例化或调用**。它是**未完成功能**，不是死代码：
- `mcp/admin/system.rs:40` 注释明确"复用 `monitoring::api::MonitoringRequestType::Health` 模式"
- `mcp/admin/mod.rs:1` 声明"为 Dashboard 提供 RESTful 管理接口"
- `datafusion/router.rs:282` 提到"供 Dashboard 的'本地化进度'面板使用"
- 5 个子模块（metrics/api/tracer/histogram/logger）实现完整，数据库可观测性是刚需

下方所有逐文件发现因此都是 **latent（潜伏）**——它们不会在生产中触发，但若未来有人接入此模块则会激活。

---

## 范围 / 基线

企业级监控框架（从未接入）：
- **histogram.rs**：Histogram（环形缓冲采样）+ LatencyHistogram（延迟百分位）
- **logger.rs**：StructuredLogger（结构化日志到 stderr）
- **metrics.rs**：PerformanceMetrics（查询统计）+ MonitoringSystem（聚合入口）
- **tracer.rs**：QueryTracer + TraceContext（分布式追踪）
- **api.rs**：MonitoringRequest/Response（HTTP API 句柄）
- **mod.rs**：re-exports

---

## 保留勿动（已验证正确 / 已有防御）

| 类别 | 位置 | 说明 | 验证 |
|---|---|---|---|
| Histogram 环形缓冲有界 | histogram.rs:50-56 | max_samples 限制，循环覆盖非 Vec push → 无无界增长 | 子代理确认 |
| snapshot checked_div | api.rs:117 | `checked_div(...).unwrap_or(0)` 防除零 | 子代理确认 |
| to_value unwrap_or Null | api.rs:160,182 | 序列化失败降级为 Null 非 panic | 子代理确认 |
| 无文件持久化 | 全模块 | 日志走 eprintln!，无 fsync 问题 | 子代理确认 |
| 无 unsafe | 全模块 | — | 子代理确认 |
| 无 await-hold-lock | 全模块 | 全同步，无 async | 子代理确认 |
| start_time 用 Instant | metrics.rs:201,224 | 单调时钟测 uptime，正确 | 子代理确认 |
| record_query 不记查询内容 | metrics.rs:70-76 | 只记 query_type（如 "SELECT"），不记原始 SQL | 子代理确认 |

---

## 🟠 应当修复（Should-Fix）

> **注意**：以下所有 🟠 均为 latent——因模块未接线而未在生产触发。若模块被接入则为真实 🟠。评级保留 🟠 以反映「若启用则有 bug」的真实风险。

### 🟠-1：metrics.rs 三处 RwLock .unwrap() — lock poisoning 即 panic

**位置**：`metrics.rs:69`（record_query write）、`metrics.rs:100`（snapshot read）、`metrics.rs:121`（query_type_stats read）

**危害**：`RwLock::read().unwrap()` / `write().unwrap()` 在锁中毒（持有锁的线程 panic）时**再次 panic**（poison 传播）。这是连锁崩溃：一个 panic 导致锁中毒 → 后续所有 record_query/snapshot 全部 panic → 监控子系统拖垮整个数据库。

**不一致性证据**：同模块 histogram.rs:50/61/103/116 和 metrics.rs:136 使用 `if let Ok(...)` 安全模式，唯独这三个用 `.unwrap()`——说明开发者知道有安全模式但在这三处遗漏。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| RwLock 在 Rust 中不会死锁（无重入） | ⚠️ 无重入但可因持有锁时 panic 而中毒；monitoring 被其他 panic 线程的 Drop 调用触发 | 缓解不足 |
| 模块未接线故不触发 | ✅ 当前为 latent，但评级保留以防未来接入 | 降级但不消解 |

**修复**：改用 `if let Ok(guard) = ... { ... } else { return default }`。

---

### 🟠-2：metrics.rs query_type_stats 无界 HashMap — OOM-DoS

**位置**：`metrics.rs:19`（`query_type_stats: RwLock<HashMap<String, QueryTypeStats>>`）、`metrics.rs:70-76`（record_query 按 query_type 插入）

**危害**：如果 `query_type` 派生自不可信/变化输入（如原始 SQL、每查询模板），攻击者发送大量不同 query_type → HashMap 无限增长 → OOM。有 `clear()` 方法（line 128）但需调用方主动触发，非自动淘汰。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| query_type 是固定枚举（SELECT/INSERT...） | ⚠️ 当前 record_query 接收 `&str`，非枚举——若调用方传原始 SQL 则无界 | 取决于调用方 |
| clear() 可定期调用 | ❌ 无定时器/无容量阈值自动触发 | 反证失败 |

**修复**：固定 query_type 为枚举，或 HashMap 加 LRU 容量上限。

---

### 🟠-3：tracer.rs enabled 标志永不检查 — disable 无效

**位置**：`tracer.rs:74`（`enabled: bool` 字段）、`tracer.rs:87-90`（create_context 无条件创建）

**危害**：`QueryTracer.enabled` 从未被 `create_context` 检查 → `enable()`/`disable()`/`is_enabled()` 全是无效实现/误导。禁用追踪后仍创建 TraceContext → 无效的开关 → 性能浪费 + 误导运维。

**修复**：`create_context` 开头加 `if !self.enabled { return None }`。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：histogram.rs max_samples==0 除零 panic
`histogram.rs:49`：`(count as usize) % self.max_samples` — max_samples=0 触发除零。`new()`（line 29/135）不校验 max_samples>0。当前唯一构造点 PerformanceMetrics::new 传 10000，安全。**公共 API 未防护**。

### 🟡-2：logger.rs JSON 注入（无转义）
`logger.rs:32-56`：`to_json` 用 `format!` 拼接 JSON，message/fields 值未转义 → 引号/反斜杠/换行产生畸形 JSON + 日志伪造（log forging）。模块从未在生产接收攻击者数据故 latent。

### 🟡-3：tracer.rs 用 wall-clock 测时长
`tracer.rs:29,49,59-66`：`SystemTime::now()` 测 duration，受 NTP/闰秒影响。`saturating_sub` 防下溢但不防错误值。应用 `Instant`（单调时钟）。

### 🟡-4：metrics.rs 文档/单位不匹配
`metrics.rs:157`：`latency_percentiles` 文档标注 `(秒)` 但实际是**微秒**（histogram.rs:154 `as_micros`）。api.rs 正确按微秒处理（p50_latency_us），export_prometheus_metrics 除以 1M 转秒。文档错误会误导未来消费者。

### 🟡-5：tracer.rs TraceContext 存原始查询
`tracer.rs:18`：`query: String` 存完整原始 SQL（含 PII/字面量）。模块内仅存储不输出故 latent，但任何未来消费者序列化 TraceContext 会泄露 PII。

### 🟡-6：logger.rs log_sequence 死字段
`logger.rs:62`：`log_sequence: AtomicU64` 初始化为 0，`#[allow(dead_code)]`，**从未递增或读取**。作者知情并静默。

### 🟡-7：histogram.rs percentile(1.0) off-by-one
`histogram.rs:69`：`(len as f64 * 1.0).floor() as usize` = len → `.get(len)` 越界返回 None。p100 应返回最大值但返回 None。

### ⚪-1：histogram.rs u128→u64 截断
`histogram.rs:43,108,154`：`as_nanos() as u64` / `as u64` 截断。延迟 < 584 年不会触发，理论问题。

### ⚪-2：generate_trace_id 可预测
`tracer.rs:115-129`：timestamp+counter，非随机。可接受（用于关联非安全）。

### ⚪-3：metrics.rs wrapping 算术
`metrics.rs:78,82`：`count += 1` / `total_latency_us += latency_us` 无 checked_add。debug 模式 panic，release wrap。~58 万年累积微秒才 wrap，理论问题。

---

## 系统性观察

### 观察 S-1：未完成功能模块的审计困境

monitoring 模块是「**编译进二进制但尚未接线**」的典型案例。这制造了审计困境：
- 所有发现都是 latent（当前不触发）
- 但 latent ≠ 安全——模块存在的每一天都是「一行 `MonitoringSystem::new()` 就激活全部 bug」的潜在风险
- 二进制体积和编译时间被浪费（1205 行未接线代码）
- 维护负担：未来开发者可能「修复」此模块以为它在工作

**建议**：补全接线（Dashboard REST API / datafusion 进度面板），或暂用 `#[cfg(feature = "monitoring")]` 门控直到接线完成。当前状态是「功能就绪但未集成」——与「最差组合」（编译了但不运行且无接线计划）有本质区别。

### 观察 S-2：metrics.rs 不一致的锁错误处理

同一文件内 `metrics.rs:69/100/121` 用 `.unwrap()` 而 `metrics.rs:136` 用 `if let Ok`——这种不一致是 code review 未覆盖的信号。建议建立 repo 级约定：**所有 `RwLock/Mutex::lock()` 必须 `if let Ok` 或 `expect("不可能中毒的理由")`**，禁止裸 `.unwrap()`。

### 观察 S-3：wall-clock vs monotonic-clock 混用

tracer.rs 用 `SystemTime`（wall-clock）测 duration（🟡-3），而 metrics.rs 用 `Instant`（monotonic）测 uptime——同一模块树内时钟类型不一致。这是常见错误：`SystemTime` 受 NTP 调整/闰秒影响，不适合测量时间段。repo 级应统一：**duration 用 Instant，timestamp 用 SystemTime**。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🟠-1 | lock poisoning 连锁 panic | RwLock unwrap | 低（3 处改 if let） | **P1**（若启用）/ P3（当前 latent） |
| 🟠-2 | OOM-DoS | query_type_stats 无界 | 低（枚举或 LRU） | **P1**（若启用）/ P3 |
| 🟠-3 | disable 无效 | enabled 不检查 | 低（+1 行 if） | P2 |
| 🟡-1 | 除零 panic | max_samples=0 | 低（+1 行校验） | P3 |
| 🟡-2 | 日志注入 | 无转义 | 低（serde_json） | P3 |
| 🟡-3 | 时长错误 | wall-clock | 低（改 Instant） | P3 |
| 框架 | 1205 行未接线代码 | 编译/体积/维护 | 低（接线或 cfg） | **P2** |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 框架 | monitoring 可能在 bin 中实例化 | ❌ grep MonitoringSystem 在 monitoring/ 外零命中 |
| 框架 | dispatch.rs 的 record_query 可能调它 | ❌ 不同模块（crate::metrics vs crate::monitoring），签名不同 |
| 🟠-1 | RwLock 不会中毒 | ⚠️ 持锁线程 panic 即中毒 |
| 🟠-2 | query_type 是固定枚举 | ⚠️ 接收 &str 非枚举，取决于调用方 |
| 🟡-2 | logger 无攻击者输入 | ✅ 模块未接线，latent |

---

## 验证门

本报告核心声明（模块未接线）经主审计人独立 grep 核验：
- [x] `grep -rn "crate::monitoring" src/ --include='*.rs' | grep -v "src/monitoring/"` → 仅 api.rs:5 + metrics.rs:5（内部）+ system.rs:40（文档注释）
- [x] `grep -rn "MonitoringSystem" src/` → 仅 mod.rs:19(pub use) + api.rs(内部) + metrics.rs(定义) → **生产零构造**
- [x] lib.rs:45 确认 `pub mod monitoring` 存在（被编译）
- [x] dispatch.rs:82 record_query → 确认是 `self.metrics.record_query`（crate::metrics，非 monitoring）
- [x] 🟠-1 metrics.rs:69/100/121 → 子代理确认 .unwrap()；metrics.rs:136 确认 if let Ok（不一致）
- [x] 🟠-3 tracer.rs:74,87-90 → 子代理确认 enabled 未被检查

**子代理覆盖范围**：全部 6 文件逐行读取。主审计人额外核验：模块未接线声明（grep 双重确认）、metrics.rs 锁不一致、dispatch.rs record_query 归属。

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 框架性：整个模块未接线 | — | **仍存在** | `crate::monitoring` 在 `monitoring/` 外零生产引用；grep `MonitoringSystem`/`PerformanceMetrics`/`QueryTracer` 全树仅测试 + 模块内部 |
| 🟠-1 | 🟠 | **已修复** | `metrics.rs:70,108` 改为 `if let Ok(s) = ...write()/read()` |
| 🟠-2 | 🟠 | **部分修复** | `metrics.rs:69-76` 加了 `MAX_QUERY_TYPES=256` 上限，超出新 type 直接 return；HashMap 本身仍无容量上界 |
| 🟠-3 | 🟠 | **已修复** | `tracer.rs:88-90` `create_context` 开头 `if !self.enabled { return None; }` |

**结论**：🟠-1/🟠-3 已修复；🟠-2 部分修复（256 类型上限但 HashMap 无界）；框架性未接线仍存在。修复提交约 `53113225`。
