# agent_memory 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/storage/agent_memory.rs`（116 行）+ `src/executor/agent_memory.rs`（235 行）+ `src/executor/agent_memory_helpers.rs`（198 行）= 549 行
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `src/storage/agent_memory.rs` — 核心数据模型（`MemoryEntry` / `MemoryType` / `calculate_importance` / `relevance_score` / `create_memory`）
- `src/executor/agent_memory.rs` — DSQP 操作路由（`execute_observe` / `execute_subscribe` / `execute_remember` / `execute_recall` / `execute_forget`）
- `src/executor/agent_memory_helpers.rs` — 子路径处理（`handle_watch_push` / `handle_watch_stop` / `handle_subscribe_pull` / `cdc_stream_for`）

**没审什么**：`src/storage/agent_memory_tests.rs` 及各 `*_tests.rs`（属常规单测，非生产代码）。

**前置说明**：audit-reports/02 §5.1.2 和 audit-reports/04 已对本模块的分布式侧（`cdc_stream_for` + `CdcStream` unbounded growth）做过专项审计，结论为 🟡-2（与 02 🟠-2 同源）。本报告补全对核心数据模型 + DSQP 路由的逐行源码复核。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `MemoryEntry` 序列化 | `storage/agent_memory.rs:43-54` | `#[derive(Serialize, Deserialize)]` + `HashMap<String, Value>` 元数据，兼容 JSON 行格式 |
| `MemoryType::default()` | `storage/agent_memory.rs:39` | `#[derive(Default)]` 显式标注 `LongTerm` 为默认，与"长期记忆为主"的产品语义一致 |
| `MEMORY_ID` 原子生成器 | `storage/agent_memory.rs:28` | `AtomicU64::new(1)` + `SeqCst`，多线程安全，无回绕保护但 u64 足够大 |
| `create_memory` 纯函数 | `storage/agent_memory.rs:81-95` | 不接触 I/O，纯内存构造，线程安全 |
| `calculate_importance` 上界 | `storage/agent_memory.rs:76-78` | `.min(1.0)` 确保 importance 不超 1.0，防止排序/过滤逻辑越界 |
| `execute_remember` TTL 双路径 | `executor/agent_memory.rs:91-94,125-129` | `req.ttl.is_some()` 判定 ShortTerm + `ttl_manager.register` 注册过期，路径清晰 |
| `execute_recall` BM25 + importance 二级排序 | `executor/agent_memory.rs:170-185` | BM25 分数主排序 + importance 次级 tiebreaker，`partial_cmp` + `unwrap_or(Equal)` 处理 NaN 安全 |
| `execute_forget` 索引清理 | `executor/agent_memory.rs:211-234` | delete 数据 + remove_vector_index + remove_text_index 三处清理，不留幽灵索引 |
| `handle_subscribe_pull` fallback | `executor/agent_memory_helpers.rs:131-135` | CDC pull 失败 → warn + fallback 本地 observer，fail-loud + 可用性优先 |

---

## 2. 必须修（🔴）

**无。** 本模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1 — `relevance_score` 全小写匹配导致 `Java` ≠ `java` 语义偏差

**位置**：`storage/agent_memory.rs:100-115`

```rust
pub fn relevance_score(content: &str, query: &str) -> f32 {
    let content_lower = content.to_lowercase();
    let query_lower = query.to_lowercase();
    let query_terms: Vec<&str> = query_lower.split_whitespace().collect();
    // ...
    let matched = query_terms
        .iter()
        .filter(|t| content_lower.contains(*t))
        .count();
    matched as f32 / query_terms.len() as f32
}
```

**现象**：函数将 content 和 query 都转为小写后做 `contains` 匹配。这是**正确的模糊匹配语义**（大小写不敏感），但函数名 `relevance_score` 和注释"返回 content 与 query 的相关度"未明确标注是大小写不敏感匹配。

**当前是否造成实际 bug**：不造成。大小写不敏感对记忆检索通常是期望行为（用户输入 "Python" 应匹配 "python"）。

**为什么放在 🟠**：问题不在实现，而在**文档/语义自证**。如果未来维护者基于"相关度 = 精确匹配"的假设做优化（如改为 word-boundary 匹配），会引入回归。当前注释不足以传递设计意图。

**验证门**：
- 🔍 `grep -rn "relevance_score" src/` → 仅 `storage/agent_memory.rs` 定义 + `storage/agent_memory_tests.rs` 测试，确认**零生产调用点**。
- 🔍 `execute_recall`（`:160`）实际走 `execute_text_search`（BM25），不走 `relevance_score`。该函数是**死代码**或仅给外部调用者用的工具函数。

**修复方向**：
- 选项 A（推荐）：函数签名加 `#[doc = "大小写不敏感的关键词包含匹配"]` 注释，明确语义。
- 选项 B：如果确认无生产调用，标记 `#[allow(dead_code)]` 或删除，减少维护负担。

---

### 🟠-2 — `execute_observe` 过滤条件收集后未使用

> **STALE — 2026-08-07 复核确认 filters 已接通。**
> 
> 完整调用链：
> 1. `agent_memory.rs:22-31` 收集 `req.filters`
> 2. `agent_memory.rs:34` 传给 `register_push_subscription(&table, filters)`
> 3. `observer.rs:187-188` 若 `filters` 为 `Some(f)` 则调用 `register_filtered_observer(table, f, cb)`
> 4. `register_filtered_observer` 将 filters 存入 `ObserverEntry`
> 5. `dispatch_event` (`observer.rs:132-136`) 对每个 entry 执行 `event_matches_filters(event, filters)`
> 
> 原报告仅 Read 了 `register_push_subscription` 签名，未追踪到 `register_filtered_observer` 的实际调用点，误判为"死代码"。grep 确认 `register_filtered_observer` 在 `observer.rs:188` 被 `register_push_subscription` 调用，且 `register_push_subscription` 被 `dispatch.rs:284` 的 `execute_observe` 调用。

---

## 4. 可以修（🟡）

### 🟡-1 — `agent_memory.rs` 全函数 `#[allow(dead_code)]` 嫌疑

**位置**：`storage/agent_memory.rs:1-116`

**现象**：grep 全仓确认：
- `MemoryEntry` / `MemoryType` / `RememberResult` / `RecallResult` — 被 `executor/agent_memory.rs` 引用 ✅
- `calculate_importance` — 零外部引用
- `create_memory` — 被 `executor/agent_memory.rs:104` 引用 ✅
- `relevance_score` — 零外部引用（见 🟠-1）

`calculate_importance` 和 `relevance_score` 是死代码，但属于"工具函数"范畴，外部用户可能通过 `pks_db::storage::agent_memory::calculate_importance` 直接调用。

**修复方向**：如果确认为公共 API 的一部分，加 `#[doc]` 说明用途；如果仅为实验性功能，标记 `#[allow(dead_code)]`。

---

### 🟡-2 — `execute_forget` 未检查 `id` 存在性

**位置**：`executor/agent_memory.rs:213-234`

```rust
let id = req.data_map().get("id").and_then(|v| v.as_i64());

match id {
    Some(id) => {
        self.storage.delete(&req.table, id)?;
        // ...
    }
    None => return Err(PksError::ValidationError("forget 操作需要提供 id 字段".into())),
}
```

**现象**：`storage.delete` 在 id 不存在时返回 `Ok(())`（bitcask delete 对不存在的 key 是 no-op）。所以 `execute_forget` 对不存在的 id 返回"成功遗忘"，而非"id 不存在"。

**影响面**：
- 客户端无法区分"记忆存在并被删除"和"记忆从未存在"。
- 与 `execute_remember` 的 `if content.is_empty()` 严格校验风格不一致。

**修复方向**：先 `storage.get(&req.table, id)?` 检查存在性，不存在返回 `ValidationError`；存在再 delete。

---

## 5. 系统性观察

### 5.1 agent_memory 模块分层清晰

```
storage/agent_memory.rs        — 数据模型（纯函数，无 I/O）
executor/agent_memory.rs       — DSQP 路由（协调 storage + index + ttl）
executor/agent_memory_helpers.rs — 子路径拆分（push/stop/pull）
```

三层分离合理，职责单一。

### 5.2 死代码清单

| 函数 | 位置 | 状态 |
|------|------|------|
| `calculate_importance` | `storage/agent_memory.rs:76` | 零引用 |
| `relevance_score` | `storage/agent_memory.rs:100` | 零引用 |
| `observe.rs` pub types | `storage/observe.rs` | 被 storage-aux 报告为死代码 |

### 5.3 与 audit-reports 02/04 的衔接

- 🟠-2（`cdc_stream_for` unbounded consumers）已在 02/04 认定为同源问题，本报告不重复。
- 02 报告的"抽样精读外部副作用路径（call/actuate/backup/agent_memory）"中 agent_memory 仅抽样，本报告补全全量精读。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 `relevance_score` 死代码/文档 | 中 | < 5 分钟 | 低（消除误导） | 无 |
| 🟡-1 `calculate_importance` 死代码 | 低 | < 5 分钟 | 低 | 无 |
| 🟡-2 `execute_forget` 存在性检查 | 低 | < 15 分钟 | 低（用户体验） | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟠-1 | `storage/agent_memory.rs:100-115` | grep `relevance_score` 全仓 → 仅定义+测试 | **推翻失败** → 确实是死代码 |
| 🟠-2 | `observer.rs:188` / `dispatch.rs:284` | grep `register_filtered_observer` → `observer.rs:188` 被 `register_push_subscription` 调用；grep `register_push_subscription` → `dispatch.rs:284` 被 `execute_observe` 调用 | **反证成功** → filters 已接通，🟠-2 作废 |
| 🟡-2 | `executor/agent_memory.rs:213-217` | 追踪 `storage.delete` 实现 → bitcask delete 对不存在 key 返回 Ok(()) | **推翻失败** → 确实无存在性检查 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> execute_remember insert 无 generation fence（但 TTL 管理器独立注册，无缓存一致性风险）

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化代码，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> execute_recall 的 execute_text_search 走 BM25 全量检索，无 batch_size 控制（BM25 内部实现决定）

[ ] 所有存储 key 的哈希强吗?
    -> next_auto_id 返回 i64 作为 key，非哈希。但这是主键，不是索引 key，不适用哈希强度检查

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 无状态机

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 🟠-1 relevance_score + 🟡-1 calculate_importance

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> execute_observe 的 table 名用户可控，但 observers.register_push_subscription 通常按 table 字符串匹配，无 SQL 拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> 🟠-2 filters 收集后是否使用：已确认接通（register_push_subscription → register_filtered_observer → dispatch_event）

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
