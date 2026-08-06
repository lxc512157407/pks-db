# `storage/tokenizer/` 审计报告

**日期**: 2026-08-07  
**模块**: `src/storage/tokenizer/` (6 files, ~1100 lines)  
**审计人**: ZCode + user  

---

## 1. 模块概览

| 文件 | 行数 | 职责 |
|------|------|------|
| `mod.rs` | 45 | 全局 `ADAPTIVE_TOKENIZER` + `tokenize()` / `feed_text_to_tokenizer()` |
| `adaptive.rs` | 269 | `AdaptiveTokenizer` (AC 自动机 + 共现统计 + 停用词过滤) |
| `aho_corasick.rs` | 151 | 手写 AC 自动机（最长匹配 + 贪心非重叠） |
| `char_util.rs` | 543 | `is_cjk` / `is_separator` / `is_latin_or_digit` + 大量边界测试 |
| `cooccurrence.rs` | 114 | Church & Hanks 共现统计 + PMI 自动发现新词 |
| `tests.rs` | 286 | AC + cooccurrence + tokenizer + BM25 集成测试 |
| **合计** | **~1408** | — |

**设计定位**: BM25 全文检索引擎的分词层。中英文混合感知：英文按空白/标点拆分，中文用 AC 自动机最长匹配 + bigram 回退。

---

## 2. 接入状态验证

| API | 调用点 | 状态 |
|-----|--------|------|
| `tokenize()` | `bm25::TextPostingIndex::insert_doc` | 活 |
| `feed_text_to_tokenizer()` | `bm25::TextPostingIndex::insert_doc` | 活 |
| `AdaptiveTokenizer` | 全局 `ADAPTIVE_TOKENIZER: LazyLock` | 活 |
| `AhoCorasick` | `AdaptiveTokenizer` 内部 | 活 |
| `CooccurrenceEngine` | `AdaptiveTokenizer` 内部 | 活 |
| `is_cjk` / `is_separator` | `adaptive.rs` + `cooccurrence.rs` | 活 |
| `is_latin_or_digit` | **仅测试调用** | **死代码**（`#[allow(dead_code)]` 已标注） |

> **结论**: 分词核心路径活。`is_latin_or_digit` 是死代码但标注了 `#[allow(dead_code)]`，供测试使用。

---

## 3. 发现清单

### 🔴 必须修复

**无**

### 🟠 建议修复

| # | 文件 | 行 | 问题 | 影响 |
|---|------|-----|------|------|
| 1 | `aho_corasick.rs` | 74-91 | `build_fail_links` 的 fail 链搜索条件 `&& self.nodes[f].children[&c] != child_idx` 可疑 | 标准 AC 算法不需要此检查；当前字典简单可能不触发，但复杂词典（重叠词）可能跳过有效 fail 目标 |
| 2 | `cooccurrence.rs` | 29-56 | `feed_text` 只统计 CJK 字符，Latin bigram 不进入共现 | `promote_to_dictionary` 只发现 CJK 新词，英文新词无法自动发现 |
| 3 | `cooccurrence.rs` | 101-112 | `evict_oldest_unigram` / `evict_oldest_bigram` 用 `HashMap::iter().next()` 随机淘汰，非 LRU | 高频词可能被随机淘汰，PMI 统计不稳定 |
| 4 | `adaptive.rs` | 252-254 | `emit_bigram_fallback` 对 len=2 输出 `[c0, c1, c0c1]`（3个token），对 len>=3 只输出重叠 bigram | len=2 特殊处理导致"你好"输出 3 个 token，与其他长度行为不一致 |

### 🟡 轻微 / 设计

| # | 文件 | 行 | 问题 | 说明 |
|---|-----|------|------|------|
| 1 | `adaptive.rs` | 15-55 | `CJK_DICTIONARY` 38 个硬编码词 | 合理起步集，但不可配置 |
| 2 | `adaptive.rs` | 57-63 | `STOP_WORDS` 62 个硬编码停用词 | 合理起步集，但中英文停用词比例失调（中文 40 vs 英文 22） |
| 3 | `adaptive.rs` | 115 | `promote_to_dictionary` PMI 阈值 `1e-4` 是 magic number | 无文档说明此值的选取依据 |
| 4 | `char_util.rs` | 94 | `is_latin_or_digit` `#[allow(dead_code)]` 死代码 | 仅测试引用，生产零调用方 |
| 5 | `char_util.rs` | 107-542 | 测试代码 435 行（占 79%） | 测试覆盖极好，但生产代码被挤压 |

---

## 4. 并发安全

| 结构体 | 线程安全 | 约束 |
|--------|----------|------|
| `AdaptiveTokenizer` | 线程安全 | `RwLock<AhoCorasick>` + `RwLock<CooccurrenceEngine>` + `AtomicBool` |
| `AhoCorasick` | 非线程安全 | 被 `RwLock` 保护 |
| `CooccurrenceEngine` | 非线程安全 | 被 `RwLock` 保护 |
| `ADAPTIVE_TOKENIZER` | 线程安全 | `LazyLock` 只读初始化 |

> **正确**: `tokenize()` 只取 read 锁（并发分词），`feed_text()` / `add_dictionary_word()` 取 write 锁（更新 AC 自动机 / 共现统计）。

---

## 5. 边界条件

| 场景 | 处理 | 状态 |
|------|------|------|
| 空字符串 | 返回空 Vec | ✅ |
| 纯标点 | `is_separator` 跳过，返回空 | ✅ |
| 单字符 CJK | bigram fallback 返回 `[c]` | ✅ |
| 两个 CJK 字符 | bigram fallback 返回 `[c0, c1, c0c1]` | ✅（🟠-4  noted） |
| AC 无匹配 | bigram fallback | ✅ |
| AC 部分匹配 | 间隙 + 尾部 bigram fallback | ✅ |
| 停用词过滤 | `STOP_WORDS.contains` | ✅ |
| PMI `count_ab=0` | 返回 0.0 | ✅ |
| PMI `total=0` | 返回 0.0 | ✅ |
| `max_entries` 上限 | evict 随机淘汰 | ✅（🟠-3 noted） |

---

## 6. 修复记录

| 时间 | 修复 | 文件 | 行 |
|------|------|------|-----|
| 历史 | H101: `AdaptiveTokenizer` 从 `Mutex` 改为 `RwLock` 读写分离 | `adaptive.rs` | 68-72 |
| 历史 | `is_separator` 控制字符 + 下划线修复（BUG-27-009） | `char_util.rs` | 24-28 |
| 历史 | `pmi_score` 缺少 log2 归一化修复（H102） | `cooccurrence.rs` | 64-81 |
| 历史 | `max_entries` 无界增长防护（审计 22 🟡-2） | `cooccurrence.rs` | 14-17, 38-55 |

---

## 7. 结论

`storage/tokenizer/` 是一个设计精巧、测试覆盖极好（435 行测试占 79%）的模块。

- **🔴 0 项**
- **🟠 4 项**：AC fail 链可疑条件 + CJK-only 共现 + 随机淘汰 + len=2 不一致
- **🟡 5 项**：硬编码词典/停用词 + magic number + 死代码

**关键风险**: `build_fail_links` 的 `!= child_idx` 条件在简单词典下可能无害，但若未来词典扩展为包含重叠词（如"人工" + "人工智能"），此条件可能导致 fail 链不完整，最长匹配退化。建议删除 `&& self.nodes[f].children[&c] != child_idx` 并补充重叠词测试。
