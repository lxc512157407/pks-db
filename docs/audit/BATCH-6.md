# BATCH-6 审计登记册（SOP 自审,2026-09-20）

- 基线 commit: 工作区(文档批量修订中)
- 审核者: ZCode + DeepSeek 六轮外部评审
- 范围声明: docs/AUDIT-SOP.md 文档自身 + §9 门禁命令全仓实测

| 编号 | 定级 | file:line | 现象 | 处置状态 | commit | SLT 回归锚点 |
|------|------|-----------|------|----------|--------|--------------|
| 6-🔴-1 | 🔴 | docs/AUDIT-SOP.md §0/§3/§8 | 标题数字三处漂移(三条铁律实为9-11、12类实为13-14、7项实为8项)——文档犯自己批判的类别9 | 修复(2026-09-20,数字改实际值+标注演进) | 本批 | 无,纯文档 |
| 6-🔴-2 | 🔴 | docs/AUDIT-SOP.md §9 门2 | 门禁命令两次失效:枚举变量名范围失真+单行grep抓不到跨行format!体 | 修复(终版=多行感知python判语义,三度修正全记录入SOP) | 本批 | 无,门禁自验证 |
| 6-🟠-3 | 🟠 | crates/pks-bitcask/src/bitcask_backend/open.rs:286（txn_journal replay 失败出口）+ txn_journal/mod.rs（replay_error 字段） | txn_journal 回放失败 reason(String)拍平进 StorageError——IO/锁毒化根因丢失类型与 source 链 | **修复（2026-09-20）**：replay_error 字段 Option<String>→Option<io::Error>（open 时不再 stringify，新增 take_replay_error 一次性消费）；出口改 PksError::IoContext{context, source}（code PKS-IO-0003，source 链保留）；锁中毒分支（非 IO 根因）改 Internal 上抛。txn_journal 测试 17/17 | 本批 | crates/pks-bitcask txn_journal 测试族 |
| 6-🟠-4 | 🟠 | crates/pks-executor/src/pipeline/saga_ops.rs:211（journal 写失败出口） | journal_err+补偿结果+mark_complete 三方信息拍平成 StorageError(String)——journal 根因（PksError，内含 source 链）丢失 | **修复（2026-09-20）**：journal_err（PksError）本体直接上抛（错误码/source 链完整）；补偿明细与 mark_complete 是描述性数据非错误链——移入 tracing::error 结构化字段全量留档（原裁决"补偿聚合有设计合理性"的落地形态）。saga 测试 56+16/全过 | 本批 | pks-executor saga 测试族 + pks-storage saga 测试族 |
| 6-🟡-5 | 🟡 | docs/AUDIT-SOP.md 铁律9 | BATCH 编号无登记处,"已修"注释不可反查 | 修复(docs/audit/BATCH-TEMPLATE.md + 本册) | 本批 | 无,纯文档 |
| 6-🟡-6 | 🟡 | docs/AUDIT-SOP.md §1.1 | 头3条裁决语义含糊(通过后第4条被推翻无规则) | 修复(改为准入门槛语义) | 本批 | 无,纯文档 |
| 6-🟠-8 | 🟠 | crates/pks-sql-compat/src/translator.rs（extract_projection UnnamedExpr/ExprWithAliases 分支；根因链全锚：lib.rs:446 extract_column_name 空串 → pax_table_scan.rs:479 usize::MAX → :923/:949 整列 Null） | **真凶不是聚合层**：`COUNT(tb)` 是 Function 投影，extract_column_name 返回**空串**混进下推列清单 → field_index=usize::MAX → 整列渲染 Null → 输出 2（标准语义 3） | **修复+终验（2026-09-20）**：translator 对非纯列投影（Function/表达式空串 + ExprWithAliases 多别名）**拒绝 DSQP 交 DataFusion**；单测 26/26 过；sweep 终验守卫生效实锤（diag 实验 8：该查询走 DF 臂 cache_hit=false 真执行）——但暴露**下一层 bug**：DF 多聚合列错乱仍输出 4 3 3 2（见 BATCH-7 7-🔴-4），types.slt 已按标准语义 `3 3 3 3` 锚定诚实挂账。空串机制本体已灭（pks-native 各语料 exec_err=0、49 条查询中仅 3 mismatch 且全部另案登记） | 本批 | corpus/pks-native/pax/types.slt（COUNT IIII 行）+ examples/codd_variant_pairs.rs 对 40（COUNT(tb) 单聚合=3 锚点对 PASS） |
| 6-⚪-7 | ⚪ | scheduler/tasks/file_reader 三处 | 门2新命令筛出的假阳性,人工裁决为合法(常量限制/业务状态/HTTP状态展示) | 排除备注:合法业务断言,豁免 | 本批 | 无 |

