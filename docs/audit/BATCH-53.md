# BATCH-53 登记册（audit 元审计：160 条挂账交叉验证 + uid 回填分支接反修复 + 册滞后销账，2026-10-08）

- 基线：2026-10-08 工作区（BATCH-51/52 同日续作；触发=用户指令"对 audit 下的审核交叉验证，看哪些没解决、哪些是文档滞后"）
- 方法：三路并行清点 BATCH-6~52 全部 49 册的未决/挂账/遗留事项（160 条）→ 抽取 18 项可机械核验的"代码未修"声明逐条 grep 实证 + 1 项亲读码 + 2 项验证债复跑

## 一、160 条三分总帐（BATCH-6~52）

| 类型 | 条数 | 说明 |
|------|------|------|
| 代码未修（真缺口） | 71 | 复合主键/DF 判重/InList Literal/UPDATE 视图/无效函数长尾/常量折叠（DF 上游）/哈希链 113 等 |
| 代码未修（验证债） | 13 | 均因"同事 WIP 断窗"阻断的复跑/全量回归，本批关闭 2 条（见 53-🟡-2/53-🟢-3） |
| 声称下轮修 | 52 | 已关闭 24 / 部分关闭 9 / **实际未承接 19**（声称移交后续批次但目标批次无记录，如 [B42+B43→B44] UPDATE 视图、[B43] pg 续行 128） |
| 文档滞后 | 18 | 册子声称与现状不符（含本批销账 5 项，见 §五） |
| 驳回仅登记 | 6 | 架构裁决不修（B13 ⛔-A/B、MySQL 独有可弃等），保持驳回 |

## 二、交叉验证核验表（18 项 grep 实证）

| 登记册声称 | 现状核验 | 判定 |
|-----------|----------|------|
| etag() 挂账（B11/B28/B38） | `math_functions/etag.rs:9` `etag_udf()` 存在，`functions.rs:239` 工厂 + `external.rs:109` 运行时注册 | ✅ 册滞后（B28-🟡-4 已修未销账） |
| date_part 18 函数"裁决不做"（B16）/复列（B36） | `fn_tail.rs:26-42` 18 函数逐一注册（weekofyear/day/year/oct/isnull/to_seconds/sleep/unix_timestamp/mid 等），`external.rs:119` 循环注册 | ✅ 册滞后（B36 已补未回写 B16 裁决） |
| 20 孤儿测试待搬迁（B9） | 逐一有 mod 注册：`lib.rs:229`（feature 门控）+ 根 `src/lib.rs:164-165` `#[path]` 重挂 + select 族 5 文件经 `select_more_tests.rs` 接回，未注册率 0 | ✅ 册滞后（搬迁已完成未销账） |
| b44_probe 探针"转正或删待拍板"（B44/B49R） | `router/cost_routing_tests.rs:190` 六形态全带断言并续"形态 7-12" | ✅ 册滞后（已转正未销账） |
| MATCH AGAINST 28 条（B30 自关） | `rewrite_match_against.rs:18` + UDF 注册在 | ✅（B30 已关，此处复验） |
| TO_VECTOR/FROM_VECTOR 6（B35/B36） | TO_VECTOR 已注册（`vector_sql_functions.rs:984` + `external.rs:157`）；**FROM_VECTOR 全仓零命中** | ⚠️ 部分 |
| uid 回填幽灵行根治（B47/48/49） | 见 §三 53-🟠-1——**默认路径注释承诺与代码相反** | ⚠️→本批修复 |
| group_concat 4（B35/B36） | 全仓无 UDF/别名实现（仅 `dml_enh.rs:719` 聚合名识别） | ❌ 属实 |
| mbrintersects 2（B36） | `.rs` 零命中，仅 ST_ 家族注册 | ❌ 属实 |
| 复合主键撞键 22（B39） | `entity_def.rs:203-205` `find(primary_key)` 仍取第一个，无 `primary_keys()`，键仍单 i64 | ❌ 属实 |
| row_matches_expr InList 只认 Literal（B44） | `expr_eval.rs:123-138` 逐字同登记册描述 | ❌ 属实 → **2026-10-09 勘误收口**：pks_provider 侧已被 BATCH-54 收编（inlist_regress_tests 6 项锚定）；翻译层非字面量元素诚实回退 DF（translator_filters/entry.rs:352）；sql_index_expr.rs:133 eval_expr_value 支持表达式元素。router 级 2 项契约测试锚定（inlist_expr_tests）|
| DF insert_into 无判重（B48） | `insert_impl.rs:15-147` 无 exists 检查；DSQP 通道 `insert_row_prep.rs:43` 有 DuplicateKey——两通道语义不一致仍在 | ❌ 属实 |
| UPDATE 视图 12（B38） | `updatable` 零命中，route UPDATE 无视图分支 | ❌ 属实 |
| hex non-UTF8 常量折叠（B20/24/33/42+B43） | 无补偿（DF ExpressionSimplifier 上游限制） | ❌ 属实（上游） |
| regexp_like 34（B33/42+B43） | 零命中无注册 | ❌ 属实 |
| tinyint 真宽度（B28） | `type_map.rs:25/35` `D→FieldType::I64` 宽度丢弃；`table_write.rs:31-33` 注释自认挂账 | ❌ 属实 |
| conv 大数溢出（B35） | `fn_tail.rs:199` 仅 `i64::from_str_radix` | ❌ 属实 |
| 哈希链 113 低置信（B46/24） | `HASH-CHAIN-116-MAPPING.md:832-946` 逐条 113 个候选无结清标记 | ❌ 属实 |

汇总：✅册滞后 5 / ⚠️部分 2（1 个本批修复）/ ❌属实 11。

## 三、真 bug 修复

| 编号 | 定级 | 位置 | 现象 | 处置 | 回归 |
|------|------|------|------|------|------|
| 53-🟠-1 | 🟠 | `crates/pks-executor/src/insert/insert_indexes.rs:128-150` | **uid 回填分支整体接反**：注释承诺"B49 终版默认同线程串行"，代码默认走 `spawn_blocking` 异步；`PKS_UID_BACKFILL=async` 反而走同步直调，`=off` 与 `=async` 行为完全相同。blame=5f66e2bbb（B49 终版重构）**落地即反**——两个月无人触发的原因：无测试引用该 env、默认路径语料全跑异步，与注释承诺相反也无人对拍。后果：B49 的幽灵行根治（读→写窗口消除）在默认路径**从未生效**，SLT 五连绿是在异步路径下跑出 | 分支交换：默认同步直调；仅显式 `=async` 才 `spawn_blocking`（保留代际防护），`=off` 维持同步。补 BATCH-53 出处注释 | executor 全量 1070/1070 见 53-🟡-2 |
| 53-🟡-2 | 🟡 | 验证债（B45 §验证门 + B50 §三） | executor 全量回归被同事 WIP 两度打断未复跑；B50 观察 993/997 四挂（create_view/vector_compact） | 复跑 `cargo test -p pks-executor --lib --test-threads=2`：**1070 passed / 0 failed / 2 ignored（123.65s）**——B45 验证债关闭；四挂随同事 WIP 收口转绿 | 本行即账 |
| 53-🟢-3 | 🟢 | 验证债（BATCH-51 §五） | pks-mcp check 曾被 pks-engine `alter_column_type` 改名半途挡住 | 复跑 `cargo check -p pks-mcp --lib`：**零错误**——B51 §五 挂账关闭 | 本行即账 |

## 四、册滞后销账清单（5 项，建议后续批次修订册文时按此）

| 册子条目 | 现状 | 销账依据 |
|----------|------|----------|
| B9-🟡-4/🟠-5 孤儿测试 20 文件搬迁 | 已全部接回编译 | §二行 3 |
| B11/B38 etag 挂账 | B28-🟡-4 已修注册 | §二行 1 |
| B16 date_part"裁决不做" | B36-🟠-1 已补 18 函数 | §二行 2 |
| B44/B49R b44_probe 待拍板 | 已转正带断言 | §二行 4 |
| B45 验证门 executor 复跑 / B50 四挂 | 1070/1070 全绿 | §三 53-🟡-2 |

## 五、仍挂账真缺口（按影响面排序，移交 backlog；2026-10-09 清偿轮更新见 §六）

1. ~~**复合主键架构缺口**（B39 撞键 22）~~——**已清偿（3c40690f1）**：诚实拒绝（表级 PRIMARY KEY(a,b) + 列级多 PK 双防线，明示 surrogate 建议）。
2. ~~**DF 通道 insert_into 判重语义缺失**（B48）~~——**已清偿（3c40690f1）**：批内 HashSet + 存量 get 两级判重，与 DSQP ensure_pk_unique 同语义。
3. ~~**row_matches_expr InList 只认 Literal**（B44）~~——**已收口（2026-10-09 勘误+锚定，8d989cca5 后续批）**：实勘三层均已修复——①pks_provider expr_eval 侧 BATCH-54 收编（既有 inlist_regress_tests 6 项绿）；②翻译层对非字面量元素**诚实回退 DF**（不静默漏行，translator_filters/entry.rs:352）；③sql_index_expr eval_expr_value 支持表达式元素求值。新增 router 级契约测试 2 项（`+v IN` / `v+5 IN` 行集正确性 + 无命中 0 行防恒真）——挂账描述过时，现以回归锚点防回潮。
4. ~~**幽灵行残余未归因 + 五连绿门禁挂起**（B48/49）~~——**已收口（2026-10-09 五连绿达成）**：uid 默认路径修正（本批 53-🟠-1）+ 同事 v11.6/v11.7 双层一致性加固后，harness v9（tests/slt-harness/b47_harness.test 三段 180765 行）**五连发全绿**：5×[stmt_err=0 / mm=0 / 60126 stmts ok / 36 queries pass]（每发约 200s，台账 D:/pks-cache/ghost-gate-ledger，exe 水位 834fbb2 含 6a6e27d66）。**转正条件达成**：v9 可移入正式回归集（SLT_FILES 冒烟清单或 CI 门禁——接线留待 CI 轮）。
5. ~~**UPDATE 视图 12**（B38）~~——**已清偿（915c419de + 8d989cca5 复原）**：简单视图透传基表 + WHERE 合并防越权 + 复杂视图诚实拒绝；附带修 try_pk_lookup 复合 WHERE 丢条件真 bug。
6. 函数长尾：~~group_concat~~（BATCH-54 已收）/ mbrintersects / ~~regexp~~（8d989cca5：regexp_matches 别名收编 19 处；md5 32 处链路验证自带）/ FROM_VECTOR / ~~conv 大数~~（f228f9d75）；方言面：tinyint 宽度——**零失败指纹不收编（定性）**。
7. hex 常量折叠（DF 上游，等 DF 版本窗口）。
8. 哈希链 113 低置信候选待人工逐条。

## 六、举一反三

- **"册滞后"与代码注释漂移同构**：修完不销账 → 下轮重复调研。本批 5 项册滞后全部是"修复 commit 未回填册子"造成。建议沉淀纪律：**修复落库时必须在当批册子销账或标注关闭于本批**（B49R 有先例，B30/B28 反而没做到）。
- **env 开关类代码是漂移重灾区**：53-🟠-1 的反向实现两个月存活，根因是"无测试引用 env + 默认路径无人对拍"——注释写什么代码就敢反着来。今后 env 分支至少钉一个默认行为测试。
- **验证债 13 条全部源于"同事 WIP 断窗"**：本批证明窗口一到可批量关闭（一次性关 3 条）。建议把"探窗复跑验证债"列为固定动作——每次本机编译窗口干净时先扫各册未关验证债。
- 声称移交未承接 19 条（如 B42+B43→B44 UPDATE 视图）：移交式挂账无目标批次确认机制，等于静默丢弃。建议移交必须写"承接批次+编号"。

## 七、提交事故记录（2026-10-08 09:55）

commit `9da023bd` 本应只含 53-🟠-1 修复 + 本册 2 文件；因本机为**共享工作树**（`.git/index` 与同事共享），提交时 index 已被预 stage 了两个同事文件，被一并扫入：
- `crates/pks-sql-compat/tests/alter_col_type_regression.rs`（同事从 pks-engine/tests/ 迁入并修复，原 E0599×12 已消）——复验 `--features sql-compat` **3/3 全绿**
- `docs/design/vector-durability.md`（去行号防漂移路径修正，与 BATCH-52 文档批同型）

两文件均验证为完成态，符合"完成才提交"标准；未做历史重写（reset/force-push 为共享分支禁忌），以此条留痕。教训：共享 index 下 `git commit` 前必须 `git diff --cached --name-only` 复核暂存清单。
