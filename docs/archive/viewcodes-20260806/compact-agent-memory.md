# 审计报告：compact + agent_memory（100% 复核修正版）

> AUDIT-SOP 逐模块源码复核 · 2026-08-07  
> 模块：`src/storage/compact.rs`（测试）+ `src/storage/agent_memory.rs`（数据模型）  
> 生产接线：`src/executor/agent_memory.rs`（remember/recall/forget 操作）  
> 备注：本报告为 100% 逐行复核修正版，修正初稿的 3 处行号错误 + 补充 4 项遗漏发现。

---

## 1. compact.rs — 孤儿测试文件

| 项目 | 内容 |
|------|------|
| **文件** | `src/storage/compact.rs` |
| **行数** | 95 行（4 个 `#[test]`） |
| **类型** | 测试代码 |
| **模块树状态** | **孤儿文件 — 未被任何 `mod` 声明引入** |

### 1.1 接线验证

```bash
$ grep -rn "mod compact" src/storage/mod.rs
# 无输出

$ grep -rn "compact" src/storage/mod.rs
# 仅出现：
#   - pks_backend/mod.rs:17 → pub mod compact_value_impl;
#   - vector/hnsw_ops/mod.rs:12 → mod compact;
```

`src/storage/compact.rs` 不在 `storage/mod.rs` 的模块树中，cargo 编译时**不会包含此文件**。4 个测试函数实际处于"写了但跑不到"的状态。

**补充上下文**：`src/storage/mod.rs` 已声明 ~150 个 `#[cfg(test)] mod ...;`（如 `agent_memory_tests` 在 `:125`，`storage_agent_memory_tests` 在 `:941`）。接线 `#[cfg(test)] mod compact;` 是 trivial 改动。

### 1.2 发现

| # | 类别 | 严重度 | 行号 | 描述 |
|---|------|--------|------|------|
| 🔴-1 | built-but-not-wired | 🔴 | 1-95 | 整个文件是孤儿：4 个 compact 测试无法被 cargo test 发现和运行 |

### 1.3 反证尝试

| 反证路径 | 结果 |
|----------|------|
| `cargo test --lib compact` 能找到测试？ | 不能。文件不在模块树，测试不可见 |
| 其他 bin/test 文件 `include!("../storage/compact.rs")`？ | 不存在此类 include |
| Cargo.toml `[[test]]` 显式指定路径？ | 不存在此类条目 |

### 1.4 修复建议

将 `#[cfg(test)] mod compact;` 加入 `src/storage/mod.rs`（**已修复，见 git diff**），使测试可被编译和运行。

---

## 2. agent_memory.rs — AI Agent 记忆数据模型

| 项目 | 内容 |
|------|------|
| **文件** | `src/storage/agent_memory.rs` |
| **行数** | 116 行 |
| **导出** | `storage/mod.rs:3` → `pub mod agent_memory` |
| **生产接线** | `src/executor/agent_memory.rs`  remember/recall/forget 操作 |

### 2.1 接线验证

```bash
# 生产调用点
src/executor/agent_memory.rs:92  agent_memory::MemoryType::ShortTerm
src/executor/agent_memory.rs:104 agent_memory::create_memory(...)
src/executor/agent_memory.rs:114 agent_memory::MemoryType::LongTerm
src/executor/agent_memory.rs:131 agent_memory::MemoryType::LongTerm (indexing branch)
```

`execute_remember` 和 `execute_forget` 直接调用 `agent_memory::create_memory` 和 `MemoryType`。`execute_recall` 走 `execute_text_search`（BM25），不调用本模块的 `relevance_score`。

### 2.2 发现

| # | 类别 | 严重度 | 行号 | 描述 |
|---|------|--------|------|------|
| 🟠-1 | dead-code-with-bugs | 🟠 | 100-115 | `relevance_score()` 是死代码：生产 recall 路径用 BM25 `_score`（`executor/agent_memory.rs:172`），从不调用此函数。函数本身实现为简单 `str::contains` 子串匹配，与模块注释声称的 "BM25 + Vector 索引" 不符。**已加 `#[allow(dead_code)]` + 废弃注释** |
| 🟡-1 | comment-deception | 🟡 | 1-21 | 模块注释列出 DSQP 用法包含 `"operation": "recall", "query_text": "..."`，暗示 recall 用本模块的 relevance_score；实际 recall 走 BM25 TextSearch |
| 🟡-2 | derive-duplication | 🟡 | 31, 33 | `#[derive(Default)]` 在第 33 行单独出现，第 31 行 `#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]` 未包含 `Default`。Rust 允许冗余 derive，但属风格问题。**已合并为单行** |
| 🟡-3 | missing-field | 🟡 | 43-54 | `MemoryEntry` 无 `ttl` 字段。注释声称 "TTL 自动过期"，实际 TTL 由 `executor/agent_memory.rs:128` 的 `self.ttl_manager.register()` 处理，不在 MemoryEntry 模型中。短期记忆过期后的清理触发机制不透明 |
| 🟡-4 | dual-id | 🟡 | 88, 107 | `MemoryEntry.id` 来自 `MEMORY_ID.fetch_add(1)`（`agent_memory.rs:88`），但 storage key 来自 `self.next_auto_id(&req.table)`（`executor/agent_memory.rs:107`）。两个独立 ID 空间，不一致 |
| 🟡-5 | fallback-sort | 🟡 | 160-207 | `execute_recall` 先调 `execute_text_search`（BM25），失败时 fallback 到 `execute_select`。Select 结果无 `_score`，后续 BM25 排序（`:171-185`）被绕过，结果顺序不确定 |

### 2.3 反证尝试

| 反证路径 | 结果 |
|----------|------|
| `grep -rn "relevance_score" src/executor/` | 无输出 — 确认死代码 |
| `relevance_score` 在测试中被引用？ | 是，2 个测试文件：`agent_memory_tests.rs`（4 测试）+ `storage_agent_memory_tests.rs`（7+ 测试）。函数死在生产路径，但测试覆盖充分 |
| `execute_text_search` 内部调用 `relevance_score`？ | 否，使用 BM25 inverted index（见 audit-reports/22） |
| `MemoryEntry.ttl` 被 `serde_json` 跳过？ | 否 — 字段根本不存在，`ttl_manager` 单独管理 |
| `execute_remember` LongTerm 分支是否触发索引？ | 是，`executor/agent_memory.rs:131-137` 调 `self.index_text_if_present(...)`，这是 recall 路径能走 BM25 的前置条件 |

### 2.4 修复建议

| # | 建议 | 状态 |
|---|------|------|
| 🟠-1 | 已标 `#[allow(dead_code)]` + 废弃注释。待 `agent_memory_tests.rs` 迁移后删除函数及测试 | ✅ 已处理 |
| 🟡-1 | 修正模块注释，说明 recall 实际通过 `execute_text_search`（BM25）完成 | 待办 |
| 🟡-2 | 合并 `#[derive(...)]` 为单行 | ✅ 已修复 |
| 🟡-3 | 如需要 MemoryEntry 级 TTL，加入 `ttl_secs: Option<u64>` 字段并接入 ttl_manager；否则移除 "TTL 自动过期" 注释 | 待办 |
| 🟡-4 | 文档化双 ID 空间，或统一为单一 ID 源 | 待办 |
| 🟡-5 | fallback 分支补 `sort_by_key(|r| r.get("importance").unwrap_or(0.0))` 或返回 `_score=0` 占位 | 待办 |

---

## 3. 严重度汇总

| 严重度 | 数量 | 条目 |
|--------|------|------|
| 🔴 | 1 | compact.rs 孤儿文件（4 测试不可运行） |
| 🟠 | 1 | relevance_score 死代码（声称 BM25 实际子串匹配） |
| 🟡 | 5 | 注释误导 / derive 冗余 / TTL 字段缺失 / 双 ID / fallback 排序 |

---

## 4. 结论

`compact.rs` 原为孤儿文件，**已在 `storage/mod.rs` 补 `#[cfg(test)] mod compact;` 接线**，4 个测试现在可被 `cargo test` 发现和运行。

`agent_memory.rs` 数据模型简洁，生产接线正确。主要风险是 `relevance_score()` 死代码存在逻辑误导（子串匹配 ≠ BM25），以及模块注释与实现不一致。核心 recall 路径走 BM25，不受死代码影响。已修复 derive 冗余，剩余 🟡 项为文档/一致性改进。
