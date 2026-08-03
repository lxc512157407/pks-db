# 审计报告 22 — bm25 + tokenizer + field_index（全文检索 + 分词 + 位图索引）

**范围**：`src/storage/{bm25,tokenizer,field_index}`，~25 文件 ~2200 行。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🔴/🟠。
**连接**：BM25 postings 与 bitcask/field_index（报告 15-16）共享数据模型但代码独立。

---

## 保留勿动

| 项 | 位置 | 说明 |
|---|---|---|
| Tokenizer 无 regex | `tokenizer/mod.rs:1-12` | 使用 Aho-Corasick 自动机最长匹配 + 单字回退；**线性时间**，无灾难回溯风险 |
| idf 不会 NaN | `bm25/index/search.rs:130` | `((n-df+0.5)/(df+0.5)+1.0).ln()` — `+1.0` 保证 ln 参数恒正 |
| RRF 生产可用 | `bm25/rrf.rs:45` | `reciprocal_rank_fusion` 被 executor/hybrid_search.rs:52、text_hybrid_ops.rs:16,99、gnn_search.rs:117、engine.rs:174 调用——**不是死代码** |
| postings 写入加锁 | `bm25/index/search.rs` 写路径 | collect_term_scores 读路径见 🟠-2 |
| AhoCorasick add_word | `tokenizer/aho_corasick.rs:32-56` | 增长受词典大小约束（每不同前缀一节点），非受输入文本约束 |

---

## 🔴 级

**无。** 此模块未发现必须修复的数据安全/安全漏洞。BM25 的 NaN 路径在生产中被 posting 源结构性地屏蔽（见 🟡-1）。

---

## 🟠 级

| ID | 位置 | 说明 | 反证 |
|---|---|---|---|
| 🟠-1 | `field_index/bitmap.rs:31-44` `set()` | `debug_assert!(pos < MAX_BITMAP_BITS)` 仅 debug 构建；release 中 `pos` 直达 `word = pos/64` → `while self.bits.len() <= word { push(0) }` 无界增长。`pos` 来自记录序号，>65536 条记录时 Vec 增长超出文档上限。 | pos 受记录数约束（非外部注入），不会瞬间 OOM；但 MAX_BITMAP_BITS=65536 的文档承诺在 release 中**完全不生效**。 |
| 🟠-2 | `bm25/index/search.rs:122-134` `collect_term_scores` | 读 postings/docs 时无锁（`&self` 读），依赖调用方永不将 `&self` 读与 `&mut self` 写别名。若在并发读写交叉时调用搜索，可能读到半写状态。 | postings 写入有锁（写入路径）；读路径 soundness 取决于调用方约定——需验证 executor 层是否保证搜索时无并发写入。 |

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `bm25/index/search.rs:201-218` `bm25_score` | 分母 `tf + k1*norm`（:207）无 `max(0.001)` floor。仅在 `tf==0 && b==1.0 && doc_len==0` 时分母为 0→NaN。生产中 posting 仅在 term 出现时存在（`tf>=1`，调用方 :194），**结构性屏蔽**。但函数接受 `tf: f32` 无断言——结构脆弱。BM25L（:211）同风险。 |
| 🟡-2 | `tokenizer/cooccurrence.rs:12-13,33-41` | `bigram_counts: HashMap<(char,char),u64>` + `unigram_counts: HashMap<char,u64>` 无 cap。`feed_text` 无界插入。通过全局 `feed_text_to_tokenizer`（mod.rs:42）喂入语料 → 无限增长。无淘汰/保留。 |
| 🟡-3 | `tokenizer/aho_corasick.rs:45` | `nodes.push()` 无显式 cap。受词典约束非文本约束，但 `add_word`(:38-56) 逐字符 clone/insert 无大小守卫。 |

---

## ⚪ 级

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `bm25/hybrid.rs:24` `HybridSearcher` | **死代码**——零生产调用者。仅被 bench.rs:7,130、tests.rs:1,156,261、examples/hybrid_search.rs:5,9 引用。文件头注释自述 `[Partial]`，生产 DSQP HybridSearch 路径由 executor/vector_ops/text_hybrid_ops.rs 实现。**注意：rrf.rs 不是死代码**（见保留勿动）。 |

---

## 重要修正

**field_index bitmap 模块不是死代码。** 先前假设错误。子代理验证确认：
- `src/storage/mod.rs:22` `pub mod field_index;` + `:77` `pub use field_index::{Bitmap, FieldIndex};`
- 生产调用者：`src/storage/planner/types.rs:1` `use crate::storage::field_index::Bitmap;` → 用于 `IndexLookupResult.bitmap`（:36），QueryPlan 的生产结构体
- 因此 🟠-1 的 debug_assert gap **从生产可达**（经查询规划器路径）

---

## 系统性观察

1. **debug_assert 安全门在 release 中蒸发**（🟠-1）：与 16-bitcask fast_scan.rs:51（有 i<64 守卫但 :164 缺失）同类。debug_assert 是开发期警告，release 中 `MAX_BITMAP_BITS` 上限**完全不存在**——文档承诺与运行时行为不符。

2. **无 regex = 无灾难回溯**（保留）：Tokenizer 全程使用 Aho-Corasick（线性），这是正确的安全设计选择。避免了 ReDoS 整类风险。

3. **hybrid.rs vs rrf.rs 分离**：HybridSearcher（死代码）与 reciprocal_rank_fusion（生产）是两个独立文件。前者封装了完整的混合搜索流程但未接线，后者仅提供 RRF 融合算法被四处调用。清理 hybrid.rs 不影响生产。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P1 | 🟠-1 | bitmap set() release 无界 | 低（debug_assert → if + clamp 或硬上限） |
| P1 | 🟠-2 | collect_term_scores 无锁读 | 需验证调用方并发约定 |
| P2 | 🟡-1 | BM25 分母无 floor | 低（加 `.max(0.001)`） |
| P2 | 🟡-2 | cooccurrence 无界 | 低（加 LRU/cap） |
| P3 | ⚪-1 | hybrid.rs 死代码 | 低（删除或标注） |

---

## 验证门

- [x] bm25_score(:201-218) 已亲自读取确认分母无 floor
- [x] bitmap.rs:31-44 已亲自读取确认 debug_assert + while push 无界
- [x] planner/types.rs:1,36 已亲自读取确认 field_index::Bitmap 生产使用
- [x] tokenizer 无 regex 已 grep 确认（src/storage/tokenizer/ + bm25/ 零 regex 匹配）
- [x] hybrid.rs 死代码已 grep 确认调用者仅 bench/test/example
- [x] rrf.rs 生产使用已 grep 确认 4 处生产调用者
- [x] 反证表无空行（本模块无 🔴；🟠 均有反证列）
