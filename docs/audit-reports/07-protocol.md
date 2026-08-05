# 07-protocol 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/protocol/` 非测试文件（19 文件 / ~3939 行；测试文件 41 个 / ~19612 行不在范围）
> 审计人：逐文件逐行

## 范围 / 基线

| 文件 | 行数 | 职责 |
|---|---|---|
| `validate.rs` | 347 | validate_request / validate_table_name / validate_backup_path / validate_value_depth |
| `filter.rs` | 570 | parse_filter：FilterOp 解析（Eq/Gt/Like/Regex/Between/Near/Within...） |
| `operation.rs` | 608 | DsqpOperation enum + Display（宏 `declare_dsqp_operations!`） |
| `request.rs` | 330 | DsqpRequest 结构 + Default + data_map/data_array/get_primary_key |
| `rate_limiter.rs` | 323 | RateLimiter（滑动窗口 + DashMap + moka LRU） |
| `idempotency_cache.rs` | 321 | IdempotencyCache（moka Cache，TTL 24h）**[DEAD CODE]** |
| `audit_log.rs` | 254 | AuditLogBuffer 环形缓冲 + AuditLogManager |
| `operation_helpers.rs` | 103 | DsqpOperation::FromStr（字符串→enum 反向映射） |
| `response.rs` | 188 | DsqpResponse 结构 + Default + ok/err 构造 |
| `update_operations.rs` | 123 | parse_update_operation（$set/$inc/$mul...） |
| `response_error.rs` | 83 | DsqpError / DsqpSuggestion 结构 |
| `response_error_code.rs` | 178 | DsqpErrorCode enum + as_str + retryable |
| `response_builders.rs` | 130 | 响应构造辅助器 |
| `audit_log_helpers.rs` | 51 | unix_to_utc（无 chrono 依赖的时间转换） |
| `types.rs` | 84 | Pagination / OrderBy / SortDirection / UpdateOperation / AggregateSpec |
| `response_batch.rs` | 32 | DsqpBatchTransaction / DsqpInteractiveTransaction |
| `response_warning.rs` | 37 | DsqpWarning |
| `event.rs` | 36 | ChangeEvent / ChangeEventType |
| `mod.rs` | 151 | 模块声明 + re-export |

---

## 保留勿动（已验证正确 / 已有防御 / 架构正确）

| ID | 位置 | 说明 | 验证方式 |
|---|---|---|---|
| VAL1 | validate.rs:11,37 | ABSOLUTE_MAX_LIMIT=1M 绝对上限兜底，即使调用方传 u64::MAX 也被 `.min()` 截断 | 读 effective_limit 计算确认 |
| validate_table_name | validate.rs:118-151 | 拒绝空/过长(>256)/null字节/`/`/`\`/`..`/`.`前缀/`-`前缀（防路径遍历 + 隐藏文件 + CLI flag 注入） | 读 match 分支确认 |
| validate_backup_path | validate.rs:161-219 | 拒绝空/null字节/`..`/绝对路径/drive前缀/非.pksb扩展名/隐藏文件组件 | 读 component 遍历确认 |
| validate_value_depth | validate.rs:222-265 | 深度限制(filters=4/data=32) + 节点总数上限(MAX_VALUE_NODES=100k)，防 DoS | 读 validate_depth 递归确认 |
| data size check | validate.rs:75-82 | data payload 16MB 上限 + 对称深度校验（防 16MB 深嵌套打穿 binary_codec） | 读确认 |
| filter limits | filter.rs:55-58 | MAX_FILTER_DEPTH=32 + MAX_TOTAL_CONDITIONS=10k，超限降级 Eq(Null)（永不匹配正常数据） | 读 check_filter_limits 确认 |
| filter type-safety | filter.rs:395-462 | build_simple_op 类型不匹配 → Eq(Null)（fail-closed，非 `unwrap_or_default()` match-all），防数据泄露 | 读 mismatch() 确认 |
| $in/$nin list cap | filter.rs:400, 403, 414 | MAX_IN_LIST_ITEMS=10k，超长列表降级 Eq(Null)，防 CPU 耗尽 | 读确认 |
| regex DoS | pks_backend/utils/filter.rs:38-87 | RegexBuilder size_limit(10MB) + dfa_size_limit(10MB) + pattern length limit + LRU cache（编译缓存+淘汰）| 读 get_or_compile_regex 确认 |
| filter propagation | filter.rs:96-98 | 逻辑算子子树超限 → contains_eq_null → 整树降级（防部分解析绕过限制） | 读 parse_logical_array_op 确认 |
| audit fail-closed | audit_log.rs:167-183 | 锁中毒返回 Err（非静默丢弃），由调用方决定 propagate vs ignore | 读 audit() 确认 |
| audit ring buf | audit_log.rs:62-77 | capacity=0 防御（防 `% 0` 除零 panic）；环形覆盖正确 | 读 push() 确认 |
| PROTO-002 | validate.rs:94-102 | Backup/Restore 的 backup_path 强制走 validate_backup_path | 读 validate_request 确认 |
| P1-3 | operation.rs:45-56 | requires_table() 方法集中管理（非硬编码列表），消除操作列表同步错误 | 读宏展开确认 |
| A-82-1 | operation.rs:14-16 | rename_all="snake_case" + 显式 rename/alias 保持向后兼容 | 读确认 |
| $inc/$dec semantics | update_operations.rs:62-69 | 尊重参数值（`$inc:5`→Add(5)），null→Inc（向后兼容），不再静默丢弃参数 | 读 build_update_op 确认 |
| multi-range operators | filter.rs:311-343 | `{$gte:30,$lte:40}` → Between(30,40) 闭区间（修复前只取第一个丢弃后续） | 读 numeric_ops 收集确认 |
| D1 | audit_log.rs:216-235 | 生产路径用实例级 AuditLogManager（executor.audit_manager），全局 free fn 保留为测试 shim | grep 确认生产调用走实例 |
| timestamp | audit_log.rs:141-153 | PR5 修复：RFC 3339/ISO 8601 UTC 格式（不用 to_string() 本地时间） | 读确认 |

---

## 🔴 必须修复（Must-Fix）

**无。**

协议层是纯解析/校验层，不含直接数据写入、持久化、SQL 执行或网络 IO（RateLimiter 虽在 mcp/http.rs 接入但本模块只提供数据结构）。无可达 🔴 级危害。

---

## 🟠 应当修复（Should-Fix）

### 🟠-1：RateLimiter `clients` DashMap 无限增长（内存泄漏）

**位置**：`rate_limiter.rs:55-63`（struct 定义）、`rate_limiter.rs:109-112`（check 方法）、`rate_limiter.rs:144-149`（cleanup_expired_clients）

**代码**：
```rust
// rate_limiter.rs:55-63
pub struct RateLimiter {
    clients: DashMap<String, ClientRecord>,      // ← 无容量上限
    client_lru: Cache<String, ()>,                // ← moka 有 max_capacity
    config: RateLimitConfig,
}

// rate_limiter.rs:107-112 — check() 方法
pub fn check(&self, client: &str) -> bool {
    // ...
    self.client_lru.insert(client_key.clone(), ());     // ← moka 有界
    let mut record = self.clients.entry(client_key.clone()).or_insert(ClientRecord { ... }); // ← DashMap 无界
    // ...
}

// rate_limiter.rs:144-149 — 清理方法（生产从不调用）
pub fn cleanup_expired_clients(&self) {
    self.clients.retain(|_, record| now.duration_since(record.last_reset) < window_duration);
}
```

grep 确认：`cleanup_expired_clients()` 在生产代码中**零调用**（仅 `rate_limiter.rs:265` 测试调用）。

**完整危害链**：
1. 公开 HTTP 服务（`mcp/http.rs:204` 对每个请求 `limiter.check(client_addr)`）
2. 每个唯一 client IP 插入 `clients` DashMap 一条 `ClientRecord`（~40 bytes: String key + u32 count + Instant）
3. moka `client_lru`（max_capacity=10000）在超过 1万客户端时淘汰旧条目
4. **但 DashMap `clients` 从不淘汰**——moka 淘汰不触发 DashMap `retain`
5. `cleanup_expired_clients()` 是唯一清理手段，但生产从不调用
6. 攻击者用伪造 IP（HTTP 代理/SOCKS 池/IPv6 段）发大量请求
7. `clients` DashMap 无限增长 → 内存耗尽 → OOM kill

**实际影响量级**：1M 唯一 IP ≈ 40MB，10M IP ≈ 400MB。不是致命级，但确实是泄漏。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| moka LRU 限制客户端数量 | ✅ 但 moka 只管理 `client_lru: Cache<String,()>`，不管理 `clients: DashMap`。两个独立数据结构，moka 淘汰不联动 DashMap | **反证失败** |
| cleanup_expired_clients 被定期调用 | ❌ grep 确认零生产调用；config.cleanup_interval_secs=60 字段存在但无后台线程读取它 | **反证失败** |
| DashMap 有内部容量限制 | ❌ DashMap 无 max_capacity 概念（与 moka 不同），只在 `retain`/`remove` 时显式删除 | **反证失败** |
| 每条记录只有 ~40 bytes，不致命 | ✅ 部分——但公网暴露的 RateLimiter 被设计来防 DoS，它自己却被 DoS 是讽刺的 | **降级缓解但不消解**，维持 🟠 |
| http.rs 的 client_addr 来自 TCP peer IP，难以伪造 | ⚠️ 取决于部署：直连 yes（TCP 层防伪），但经反向代理/X-Forwarded-For 则可伪造（需检查 proxy header 处理）。此处 client_addr 来自 `remote.ip()`（TCP 层），基本可信 | **缓解但不消解**——合法的高基数客户端池（如 CDN/NAT）也触发泄漏 |

**修复方案**（二选一）：
1. **最小修复**：在 `check()` 末尾以低概率（如每 1000 次调用）调用 `cleanup_expired_clients()`
2. **架构修复**：合并 `clients` + `client_lru` 为单一 `Cache<String, ClientRecord>`（moka 直接存储记录），彻底消除双数据结构不一致

---

### 🟠-2：AuditLogManager 纯内存（重启丢失全部审计记录）

**位置**：`audit_log.rs:34-46`（AuditLogBuffer 纯内存 Vec）、`audit_log.rs:48-59`（new() capacity=10000）

**代码**：
```rust
pub struct AuditLogBuffer {
    pub entries: Vec<AuditEntry>,  // ← 纯内存
    pub capacity: usize,            // 10000
    pub head: usize,
    pub len: usize,
}
```

grep 确认：审计日志**零磁盘持久化**（无 fsync / write / save / persist 相关调用）。

**完整危害链**：
1. 所有写操作（insert/update/delete/actuate/create_table/drop_table）调用 `audit_manager.audit()` 写入内存环形缓冲
2. 容量满后环形覆盖（FIFO），最旧条目被丢弃（设计行为）
3. 进程重启（含正常停机 Drop + 重启）→ **全部审计记录丢失**
4. 合规场景（等保/GDPR/SOC2）要求审计日志持久化且防篡改 → **不满足**

**实际影响**：
- 开发/测试环境：可接受（审计用于调试，重启清空无妨）
- 生产合规环境：**不满足审计持久化要求**。审计日志必须独立于数据库进程生命周期。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| 审计日志只用于运维查询，不需要持久化 | ✅ 若产品定位不含合规审计，则可接受。但模块文档（§10.3.6）标题为「审计日志」，且记录 agent_id/operation/table/filters/result/IP/trace_id——这些字段明显面向合规而非运维 | **降级但不消解**，维持 🟠 |
| 外部系统（如 ELK）可以从 trace_id 重建审计 | ❌ 未见任何 ELK/syslog/forwarding 集成代码；AuditEntry 仅存内存 | **反证失败** |
| 环形缓冲 capacity=10000 够用 | ✅ 在活跃时段够用，但重启即清零；且 10000 条后旧记录被覆盖（即使不重启也丢） | **部分缓解但不消解** |

**修复方案**：审计日志持久化到独立文件（如 `audit/{date}.jsonl`，append-only + 定期 fsync），或输出到外部日志系统（syslog/OTLP）。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：IdempotencyCache（moka）是死代码

**位置**：`idempotency_cache.rs:46-141`（整个 `IdempotencyCache` struct + impl）

grep 确认：
- 生产路径使用 `DsqpExecutor.idempotency_cache: RwLock<HashMap<String, (DsqpResponse, Instant)>>`（`executor/state.rs:76`）
- `IdempotencyCache::with_defaults()` / `::new()` **仅在 `idempotency_cache.rs` 自身测试中调用**（5 处）
- 生产代码无任何 `IdempotencyCache` 实例化或方法调用

这确认了 memory `code-quality-audit-20260803` C1 的发现：「TWO moka caches (IdempotencyCache=dead, DataFusionCache=live)」。

**影响**：
- ~140 行死代码（含测试）增加维护负担
- moka 依赖被死代码引用，误以为 moka 在幂等路径生效
- 与生产 `RwLock<HashMap>` 功能重叠（但后者无 TTL 淘汰、无 LRU、无容量上限）

**建议**：删除 `idempotency_cache.rs`，或将生产的 `RwLock<HashMap>` 替换为 `IdempotencyCache`（后者有 TTL+LRU+容量上限，更健壮）。后者是更好的选择，因为生产的 HashMap 无界增长正是 02-executor 🟠-1 的根因之一。

---

### 🟡-2：operation_helpers FromStr 与 declare_dsqp_operations! 宏双维护

**位置**：`operation_helpers.rs:13-103`（FromStr 手写 match 表）vs `operation.rs:70-...`（宏定义）

两处独立维护操作名→variant 映射。新增操作必须同时改两处。FromStr 遗漏新操作会导致解析时报「未知操作」（非静默，但功能缺失）。

**缓解**：FromStr 未知操作返回 Err（fail-closed），不会静默丢弃。且宏的 `all_operation_names()` 可用于运行时一致性检查。

**建议**：用 `#[derive(FromStr)]` 或宏同时生成 FromStr，消除双维护。

---

### 🟡-3：GLOBAL_AUDIT_MANAGER 静态 shim

**位置**：`audit_log.rs:219-235`

生产路径已改用实例级 `AuditLogManager`（D1 修复），但模块级 `once_cell::Lazy<GLOBAL_AUDIT_MANAGER>` 仍保留，且 `audit()` / `query_audit_log()` / `audit_log_count()` free fn 委托它。

**影响**：遗留全局静态可能被新代码误用（绕过实例隔离）。但已标注「测试兼容 shim」且有详细注释。

**建议**：如果确认无非测试调用方，可加 `#[cfg(test)]` gate。

---

### ⚪-1：unix_to_utc 手写日期算法

**位置**：`audit_log_helpers.rs:11-51`

无 chrono 依赖的手写 Unix epoch → UTC 转换。逻辑标准（闰年规则 + 月份天数表），但手工维护。2100 年非闰年的边界已正确处理（`(year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)`）。

**不修**——避免引入 chrono 依赖，且算法正确。

---

### ⚪-2：RateLimiter Clone 实现

**位置**：`rate_limiter.rs:65-73`

`RateLimiter` 实现了 `Clone`，但 `DashMap::clone()` 和 `moka::Cache::clone()` 都是浅拷贝（共享内部 Arc）。clone 后两个 limiter 共享同一份数据——语义可能不符合调用方预期。

**不修**——`mcp/http.rs` 使用 `Arc<RateLimiter>`（不 Clone），生产路径无 Clone 调用。

---

### ⚪-3：DsqpResponse 字段过多（17 个非 Option + Option）

**位置**：`response.rs:20-63`

响应结构有 17 个字段，大量 `skip_serializing_if`。每次构造需列全部字段（Default::default() + 覆盖个别字段 或 全量手写）。response.rs 本身有 5 处几乎相同的字段列表（Default / ok / err / err_simple / from_error）。

**不修**——用 `..Default::default()` 可简化，且 `#[derive(Default)]` 未来可消除手写。

---

## 系统性观察

### 观察 S-1：协议层是安全边界，validate.rs 是硬化典范

`validate.rs` 是整个 repo 中防御最全面的文件之一：
- 路径遍历（table_name + backup_path 双重校验）
- DoS（depth + node count + data size 三层限制）
- 安全降级（filter 类型不匹配 → Eq(Null) fail-closed，非 match-all）
- ReDoS（regex size_limit + dfa_size_limit + pattern length + LRU cache）

protocol 层的**输入校验质量明显高于** datafusion/mcp 层（后者有 condition injection 等 🟠）。这说明开发者把协议层当作信任边界处理，上层则假设输入已校验。

### 观察 S-2：moka 双缓存问题再次出现

protocol 模块确认了 memory `code-quality-audit-20260803` C1 的发现：
- `IdempotencyCache`（protocol/idempotency_cache.rs）= **DEAD**（生产用 RwLock<HashMap>）
- `client_lru`（protocol/rate_limiter.rs）= **LIVE**（实际用于 LRU 限制）

加上 cache 模块的 `DataFusionCache`（LIVE），repo 中有 3 处 moka 使用，其中 1 处完全死代码。建议统一审计 moka 依赖的必要性。

### 观察 S-3：RateLimiter 双数据结构不一致模式

RateLimiter 用 `DashMap` 存实际数据 + `moka Cache` 做 LRU 淘汰。但两者不联动——moka 淘汰不清理 DashMap。这是「两个数据结构管理同一概念但不同步」的反模式。正确做法是用单一 `Cache<String, ClientRecord>` 让 moka 直接管理完整记录。

类似模式：executor 的 `idempotency_cache: RwLock<HashMap>` 也是手写无淘汰缓存，而死掉的 `IdempotencyCache` 恰好有 TTL+LRU。两处都应统一到单一缓存抽象。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🟠-1 | RateLimiter 内存泄漏 | 公网暴露 DoS | 低（merge 到单一 moka Cache 或定期 cleanup） | **P1** |
| 🟠-2 | 审计日志重启丢失 | 合规不满足 | 中（需设计持久化方案） | **P2**（取决于产品定位） |
| 🟡-1 | IdempotencyCache 死代码 | 维护负担 + 误导 | 低（删除 或 替换生产 HashMap） | P3 |
| 🟡-2 | FromStr 双维护 | 新操作遗漏报错 | 低（宏统一生成） | P3 |
| 🟡-3 | GLOBAL_AUDIT_MANAGER shim | 误用风险 | 低（加 cfg(test)） | P3 |
| ⚪-1 | 手写日期算法 | 无 | — | 不修 |
| ⚪-2 | Clone 语义模糊 | 无（生产不 Clone） | — | 不修 |
| ⚪-3 | Response 字段多 | 无 | — | 不修 |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🟠-1 | moka LRU 限制客户端数量 | ❌ moka 只管 `client_lru`，DashMap 独立无界 |
| 🟠-1 | cleanup 定期调用 | ❌ grep 零生产调用，cleanup_interval_secs 字段无消费方 |
| 🟠-1 | client_addr 来自 TCP peer IP 不可伪造 | ⚠️ 缓解——直连可信，但高基数合法客户端（CDN/NAT）也泄漏 |
| 🟠-2 | 审计只用于运维，不需持久化 | ⚠️ 取决于产品定位——降级但不消解 |
| 🟠-2 | 外部系统重建审计 | ❌ 无 ELK/syslog 集成代码 |
| 🟡-1 | IdempotencyCache 可能被 MCP 层调用 | ❌ grep 确认仅自身测试调用 |
| 🟡-2 | FromStr 遗漏会静默失败 | ❌ 返回 Err(fail-closed)，非静默 |

---

## 验证门（本报告引用的每个 file:line 均经 grep / Read 核验）

- [x] IdempotencyCache 死代码 → grep `IdempotencyCache::with_defaults\|::new` → 仅 idempotency_cache.rs 测试
- [x] 生产 idempotency_cache → Read executor/state.rs:76 确认 `RwLock<HashMap>`
- [x] RateLimiter 生产使用 → grep → mcp/http.rs:72 `RateLimiter::with_defaults()`
- [x] cleanup_expired_clients 零生产调用 → grep → 仅 rate_limiter.rs:265 测试
- [x] audit 零磁盘持久化 → grep `audit.*persist\|save.*audit\|audit.*fsync` → 零结果
- [x] regex DoS 防御 → Read pks_backend/utils/filter.rs:38-87 确认 size_limit + dfa_size_limit
- [x] validate_table_name → Read validate.rs:118-151 确认全部拒绝条件
- [x] validate_backup_path → Read validate.rs:161-219 确认 .pksb + hidden + absolute 检查
- [x] filter type-safety → Read filter.rs:395-462 确认 mismatch() = Eq(Null)
- [x] $in/$nin cap → Read filter.rs:400-414 确认 MAX_IN_LIST_ITEMS=10k
- [x] FromStr 双维护 → Read operation_helpers.rs:13-103 + operation.rs:70 对比确认
- [x] GLOBAL_AUDIT_MANAGER shim → Read audit_log.rs:219-235 + grep 生产调用确认走实例

## 九. 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🟠-1 | should-fix | ✅ FIXED | `rate_limiter.rs:61-63` → 单一 moka Cache |
| 🟠-2 | should-fix | ❌ STILL EXISTS | `audit_log.rs:119` — audit_log_persist.rs 存在但从未接入 |
| 🟡-1 | can-fix | ✅ FIXED | `state.rs:210` → 生产路径使用 IdempotencyCache |
| 🟡-2 | can-fix | ✅ FIXED | `operation_helpers.rs:4-12` → 统一 FromStr |
| 🟡-3 | can-fix | ✅ FIXED | `intelligent.rs` 已删除 |
