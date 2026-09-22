# BATCH-23 审计登记册（ALTER TABLE 一刀切跳过 → 子句分流 + no-op ALTER 语义等同预处理，2026-09-22 深夜）

- 基线 commit: 工作区（plan55 外部语料战役线第十三批，接续 BATCH-22）
- 触发: B22 剩余 No field named 39 条中 new_col 族（heap_btree/heap_hash）=
  `ALTER TABLE ADD COLUMN` 被 runner 一刀切跳过（BATCH-12 决策）的下游。
  核证发现 **router 的 AddColumn/RenameTable/RenameColumn 早已实现**（Plan52）
  ——又一过期跳过决策。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|---|---|---|---|---|---|
| 23-🟠-1 | 🟠 | tests/slt_corpus_runner.rs `is_alter_stmt`（重写为子句分流） | `ALTER TABLE ... ADD COLUMN` 一刀切跳过（236 条）→ 已实现的 ADD/RENAME 被跳，new_col 缺列级联 | **子句分流**：RENAME 全放行；ADD 后第二词为约束/索引关键词（PRIMARY/UNIQUE/FOREIGN/PARTITION/INDEX/KEY/FULLTEXT/SPATIAL/CHECK/CONSTRAINT/SUBPARTITION）→ 跳，列名/COLUMN → 放行；**复合 ALTER**（顶层逗号后还有 add/drop/change/modify 等动作）→ 整条保守跳（router 逐 op 执行，后随不支持子句让整条失败，heap_btree:214 实锤）；DROP/CHANGE/MODIFY/DISABLE/ENABLE 等仍跳 | self-test 36/36；B23b 全量 12660/1157 |
| 23-🟠-2 | 🟠 | scripts/mysql_mtr_to_slt.py `is_noop_alter` + engine `alter_rename_table_impl` 自重命名短路 | 87 条 MySQL 专有 ALTER（裸 `ALTER TABLE t1;` 19 / `REMOVE PARTITIONING` 56 / 纯表选项 ~12）sqlparser 全解析不了——但 **schema 不变 = 语义 no-op**（用户拍板：语义相同就预处理） | 转换器预处理为 `ALTER TABLE t1 RENAME TO t1;`（SQL 语义等同 no-op；router RENAME 已支持）；engine 加 `old==new → Ok(())` 短路（原路径撞 "rename target must be free" 拒绝）。真分区重整（REORGANIZE/COALESCE/ADD PARTITION）不放行 | 转换器 17 形态终测全过（REW 7 / SAME 10）；partition_column 3 条改写抽查 |
| 23-🟡-3 | 🟡 | scripts/mysql_mtr_to_slt.py `is_noop_alter` 表选项循环剥离 | `AVG_ROW_LENGTH=10 DEFAULT CHARSET=latin1` 多选项组合 + `DEFAULT CHARSET`（DEFAULT 前缀）/`CHARACTER SET utf8`（空格分隔值）三形态初版漏 | 循环剥首项（长名优先排序）+ `(?:DEFAULT\s+)?` 前缀 + `\s*[\w.]+` 值部兜底 | self-test 36/36（+7 ALTER 用例） |

## 战果（mysql-mtr-10pct 101 文件全景）

- **B22 基线 12562 ok / 1151 err（91.0%）→ B23 终验 12660 ok / 1157 err
  （91.1%）**：+98 ok（分母 +79：ALTER 从跳过转执行/真空，口径回归）
- skip_alter 236 → **131**（-105：ADD/RENAME 放行 + no-op 预处理转执行）
- partition_pruning.slt +53 ok（ADD 放行主收益）；comment_column2 +13、
  upd_del_single_to_multi +6、myisam +6、ctype_gb18030_* +8
- **对 BATCH-13 基线 82.7% 累计 +8.4pp**

## honest 备注

- 净 err 1151→1157（+6）：放行的 ALTER 里部分执行报错（分区重整漏放形态、
  stale provider 面）+ gis-rtree/opt_hints 老 flaky 对冲。ok 计数含 skip→ok
  转正（分母 +79），通过率口径持平微升
- heap_btree:214 复合 ALTER 首轮放行失败（add column 成功但 add key 报
  NotImplemented）→ 已保守化整条跳。**教训：放行检测必须看整条语句的所有
  动作子句，不是第一个**

## 回归验证

- self-test **36/36**（+7）；runner 19/19；`cargo check --lib` 零错误
- pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**（零误伤）
- 台账：target/slt-ledger-b23b/（终验）、b23（首轮）、b23-probe2（探针）、
  b23-pks/、b23-slt/
