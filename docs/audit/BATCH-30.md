# BATCH-30 审计登记册（MATCH AGAINST 全文检索接线——B27 P2 队列第一项，2026-09-23）

> 编号注记：本批原序 BATCH-29，落册时发现 29 已被并行线注册（plan47 W1-W3 性能/RESP 线，
> 2026-09-22 19:00）——按 BATCH-15 让号先例改用 30。册内编号前缀保持本批语义。

- 基线 commit: 工作区（B28 终验 12775 ok / 1049 err = 91.8% 之后）
- 触发: 用户"继续"——按 B27 P2 队列（空间 152 / auto_increment 84 / 全文 28 / info_schema 视图 43）
  选全文索引开工：算法层地基已在仓（pks-fulltext bm25），缺口最小。

## 落地清单

| 编号 | 定级 | 根因 | 修复 | 落点 | 状态 |
|---|---|---|---|---|---|
| 30-🟠-1 | 🟠 | MATCH...AGAINST 28 条 "Unsupported ast node: MatchAgainst"——sqlparser 0.62 能解析（AST 存在）但 DF sqltorel not_impl | **文本层改写**（B13 双引号/B16 函数降级同款先例，不动 DF）：`rewrite_match_against` 手写词法扫描器（同文件 9 个改写函数同款风格，不引入 regex 依赖）——`MATCH(cols) AGAINST('q' [IN BOOLEAN MODE])` → `match_against(cols, 'q', bool)` | parser.rs（新函数 + context.rs sql()/sql_dataframe() 两处挂链） | ✅ 单测 7 形态 |
| 30-🟡-2 | 🟡 | **WHERE 面谓词类型**（探针首轮全红暴露）：match_against 返回 Float64，DF 拒绝 "Cannot create filter with non-boolean predicate" | 谓词上下文判据：MATCH 前最近非空白 token 是 WHERE/AND/OR/ON → 补 `> 0`；投影/ORDER BY/FORMAT 内保持分数表达式 | parser.rs（同函数内回看 out 尾 token） | ✅ 探针 M1-M7 全绿 |
| 30-🟡-3 | 🟡 | `match_against` UDF：行级简化计分（无倒排索引——语料全 statement ok 块只求过滤/排序不报错） | 自然语言模式=query 词命中率；布尔模式=`+w` 必含（缺→0）/`-w` 排除（含→0）/`w*` 前缀/裸词 +0.5；多列合并文本；大小写不敏感分词 | math_functions.rs + functions.rs 工厂 + context.rs 注册 | ✅ 单测 4 条 |
| 30-🟡-4 | 🟡 | FORMAT(x,d) 缺（fulltext_order_by 6 处 FORMAT(MATCH(...),6) 挡路 + etag 1 处） | `format_udf`：MySQL 千分位格式化；**半远离零舍入**（Rust `{:.d}` 半到偶——FORMAT(0.5,0) 应 '1' 非 '0'，单测暴露）；数值宽类型面 + 数字串；NULL 传播 | 同上三件套 | ✅ 单测 5 断言 |

## 战果

- **fulltext 三文件**：MatchAgainst 报错 **28→0**；fulltext_order_by 27→15 err
  （剩余主体 = "Column 'a' non-nullable but contains null"——AUTO_INCREMENT PK 列 bulk
  insert 面的读侧数据问题（27-🔴-2 家族另一面相），MATCH 修好后下一层诚实显形，另案）
- **101 文件全量（target/slt-ledger-b29/，台账目录名保留原序）**：**12791 ok / 1033 err = 91.9%**
  （B28 基线 12775/1049 = 91.8%，+16 ok；对 BATCH-13 基线 82.7% **累计 +9.2pp**）
- **双回归全绿**：pks-native **152/152 = 100%**（B28 轮 23 条 mismatch **未复现**——
  见过程注记 1）；sqlite select1 **659/1000 持平**
- compat **218/218**（match_against 改写 1 + 计分 4 + format 1 = 6 条新增）；runner 19/19

## 过程注记

1. **B28 轮 23 mismatch 未复现（重要）**：本轮 pks-native sweep 152/152 全绿（B28 轮
   145q/122 pass/23 mismatch，且分母 145→152 含 variant 面扩容）。B28 归因方向
   （干净探针全对 → 引擎主路径无罪）正确，根因补充定性：**非确定性**——跨文件状态
   泄漏第 6 次观测（B20/24/25/26/28 家族），或 B28 轮撞上同事读侧 WIP 中间态编译产物。
   该立项证据链再 +1（B28 册同步更新）。
   **→ plan57 终裁（2026-09-24，docs/plans/plan57-sweep-isolation.md v1.6）**：
   soak38 两轮背靠背证伪进程内状态累积（free 平直 -471MB、挂死位 0.1s、
   38/38 双过），"跨文件状态泄漏"模型出局——本条两假说中 **"WIP 中间态
   编译产物"升级为最可能解释**（B28 轮 sweep 跑在同事半成品代码上）。
   家族十次观测全部收口：环境窗口事件（内存挤压/WIP 中间态），非 runner
   缺陷；工具常备（startup_halt 落账/SLT_EXPECT_FILES/边界探针）已入库。
2. 探针三轮迭代：首轮全红（谓词类型）→ 补 `> 0` 后 M1-M6 过 → M7 暴露 FORMAT 缺 →
   FORMAT 舍入模式又被单测抓住（Rust 半到偶 vs MySQL 半远离零）。**每轮探针暴露
   下一层真实缺口**——比一次写完再跑的命中率高。
3. 同事编译窗口穿插：本批多次被 bench/build 抢占 target 锁（bench→build pks-resp 轮转），
   sweep 重跑两轮。编译排队时间 > 实际开发时间再现。

## 回归验证

- compat 218/218；check 零错误；runner 19/19
- fulltext 三文件 / 101 全量 / pks-native / sqlite 四轮跑批全过（台账 target/slt-ledger-b29*）
- 探针资产：examples/diag_match_against.rs（M1-M7 七形态常驻，Cargo.toml 已注册）
