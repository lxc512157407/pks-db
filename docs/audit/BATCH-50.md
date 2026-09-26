# BATCH-50 登记册（MTR 语料吸收 + 错误三分法 + 同族缝三修，2026-09-26）

- 基线：2026-09-26 工作区（B42/45 之后，语料轮换收编战役线）
- 触发：用户指令——①"哪些语料没吸收的转进来" ②"错误要深挖到底是方言还是 DF 不支持还是我们的 bug，是我们的要修" ③"复查/继续优化"
- 编号说明：46/47 已被 plan58/59 与 fuzz 战役占用，本册顺延 50

## 一、语料吸收收编（转换 + 接线）

| 项 | 处置 | 结果 |
|---|------|------|
| mysql suite 作用域外三套件 | 转换器 v1 直转：innodb 709/799、engines/funcs 291/291、sys_vars 739/776（合计 1739/1866 = 93.2%）+ 方言归一化 → `corpus/mysql-suite-*-norm` | ✅ 挂夜巡 `rotate_mysql_suite`（日模 3 交替、15 文件/夜：innodb 47 夜 / funcs 20 夜 / sys_vars 50 夜一轮） |
| 转换率口径修正 | 用户记忆"95%"核实为**主套件口径成立**：mysql-test/t/ 1403/1543 = 90.9%；此前"15%"系整棵树 9566 误作分母（suite/* 二级套件从未入作用域）。tidb 同理：flat 260/261 = 99.6%，"52%"系镜像目录重复计分 | ✅ 口径已修正入 tasks.json `_excluded_corpus` |
| 低价值套件登记 | rpl(666)/rpl_gtid(278)/rpl_nogtid(186)/group_replication(994)/ndb(366)/x(332)/perfschema(782)——复制/集群/协议/introspection 面，单机执行器不涉及，转了≈全 stmt_error | ✅ 有意排除登记（`_excluded_corpus`），从"静默没转"变"登记为什么不转" |
| tidb 轮换指错源修正 | 初版 rotation 指向外部原始 `.test`（MySQL 方言 runner 不吃），当日自纠为仓内转换产物 `corpus/tidb-mtr-*-slt-norm` | ✅ dry-run 验证通过 |
| pgvector-test 28 文件 | 唯一零吸收家族（0 转换 0 执行），`pg_regress_to_slt.py` 现成可转 | ⏸ 未动（非本轮授权面，登记在案） |

## 二、错误三分法（10585 错的机械归因 + 人工复核）

工具：`scripts/mtr_err_triage.py`（D 级联先剥离 > A 方言 > B 上游 > C 引擎可疑池）；
报告：`target/mtr_err_triage_slt-ledger-mtr-v14-fixed.md` / `...-tidab-v18fx.md`（含逐条 C 类明细）。

| 类 | mysql v14（4225 错） | tidb v18fx（6361 错） | 定性 |
|---|---|---|---|
| A MySQL 特有 | 20.0% | 27.5% | SHOW/信息模式/`@@变量`/`@var:=`——转换器 skip 漏网，非缺陷 |
| B DF 上游 | 34.8% | 18.3% | ParserError / not implemented（行值 IN 子查询、ANY-ALL、递归 CTE limit）/ MySQL 函数缺口（elt/field/string_agg） |
| C 可疑池 | 21.6% | 21.7% | 四小组：🔴元数据不一致 / 🟡方言宽容 vs DF 严格类型（最大宗，产品决策）/ 🟡SET 注册表 / ⚪环境性 |
| D 级联 | 23.6% | 32.5% | 前文 DDL 失败连坐，真因已被 A/B 吸收 |

## 三、真 bug 修复（C 类最强信号闭环，"declared as non-nullable but contains nulls" 55 处）

| 缝 | 根因 | 修复 | 回归锚 |
|---|---|---|---|
| UPDATE 显式置 NULL | update.rs 775 行零 NOT NULL 校验（INSERT 侧 09-08 已修、UPDATE 漏网）→ 静默落库 NULL，后续任意 SELECT 物化即炸 | `not_null_violation_error`：字面 null → 拒绝（措辞对齐 insert 侧） | `update_operator_matrix_tests::update_rejects_explicit_null_on_not_null_column` ✅ |
| INSERT 缺列（NOT NULL 无 DEFAULT） | **注释撒谎实锤**：09-08 注释声称"无 default 且无值→拒绝"，代码只填 DEFAULT 不拒绝 → 静默落 NULL | None 分支补 ValidationError（MySQL 1364 同义） | `insert_deep_tests::insert_missing_not_null_without_default_rejected` ✅ |
| UPDATE PUT 模式缺列 | PUT=整行 replace 只带补丁键 → 替换后短行读侧补 Null | PUT 分支：缺 NOT NULL 列 → 拒绝（missing column in PUT replace） | `update_put_missing_not_null_column_rejected` ✅ |
| 存储层/DF 层排除 | 引擎级测试（ADD COLUMN 后 scan 无 NULL）+ SQL 全链路测试（ALTER-only 形态现树不复现）双双通过 | 无需修 | `pks-engine/tests/alter_addcolumn_regression.rs` + `pks-datafusion/tests/alter_addcolumn_regression.rs`（均挂夜巡 regress 门）✅ |

验证：pks-executor lib 全量 993/997（4 挂 = 同事 dispatch 重构域 create_view/vector_compact InvalidOperation，与本批零关系，留痕不碰）。

## 四、SET 挂账收编（30 处）

- 收编面：`SET [SESSION] TRANSACTION ISOLATION LEVEL X`（14）+ `SET TRANSACTION READ ONLY`（1）+ `SET transaction_read_only=0/1`（14）+ 白名单会话变量（autocommit/sql_mode/charset/time_zone 等 24 键）
- 实现：`router.rs` route() DDL 区 `Statement::Set` no-op 拦截；SetTransaction 全接受、SingleAssignment 按白名单、未知变量保持原 DF 报错（不吞未知面）
- 回归锚：`router::tests::set_session_statements_noop_accepted`（6 正例 + 1 未知变量反例）。等窗静态核对抓到并修正一处真编译错（ObjectNamePart 需 as_ident() 解包，不能直接 .value）
- **验证状态：⏸ 未编译验证**——router 在 sql-compat feature 门内，pks-sql-compat 正被同事模块拆分（translator_filters/mod.rs 函数头残壳断窗，13:41:39 后零写入）。窗开即跑；夜巡 `regress_alter_addcolumn_sql` 任务同窗自愈。若同事收编本册发现该窗长期不开，此节为**未验证代码**——这是本册唯一开放项。

## 五、接线登记（防静默资产）

- 夜巡 tasks.json 16 组 157 任务：+rotation 组 5 任务（crates/sqlite-slt/pg-regress/tidb/mysql-suite）、+regress 2 门（alter_addcolumn engine/sql）、+`_excluded_benches`（9 手动档）+`_excluded_corpus`（7 低价值套件 + .result v2 挂账）
- fuzz 连环 exit 1（09-26 晨）定性：编译撞同事 WIP 断窗（fuzz 构建 11 错），非 crash，best-effort 自愈

## 验证门

- [x] pks-executor：三条同族缝回归锚绿；lib 全量 993/997（4 挂属同事 dispatch 域）
- [x] alter_addcolumn 双门绿（engine + sql feature 面）
- [x] tasks.json JSON 解析（16 组 157 任务）；rotation 五 suite dry-run 全绿；三套件 -norm 文件数对拍全等（709/291/739）
- [x] cargo check -p pks-executor / -p pks-datafusion（无 feature 面）零错误
- [⏸ SET 收编 feature 面编译 + 回归：等同事 sql-compat 窗（第四节开放项）
- [⏸ 根包 `cargo check --lib`：同事 14374 文件重构中间态（record_outcome 等），非本批引入

## 过程注记

1. 三次撞同事实时重构断窗（datafusion arrow_conv / engine builder_distributed_tests / sql-compat translator_filters），均未碰 WIP 文件；round34 测试追加块曾因 builder 域连坐编译，当日撤回改独立集成测试 target 规避。
2. 复查环节抓到两个同族缝（INSERT 缺列注释撒谎 + PUT 缺列），证明"修一个缝必须审计同族面"——与 SOP 铁律"修订者是最大新 bug 源"同源的防御动作。
3. 行号漂移教训：v14 台账（09-19 跑）与语料 09-25 重转换后的行号无法精确对位，C 类明细中的 file:line 只能当语料锚点不能当复现坐标——复现一律以语句原文重定位。


## 六、B 档完善批（2026-09-26 下午续）

| 项 | 处置 | 结果 |
|---|------|------|
| pgvector-test 收编 | 转换器先修一个真 bug：SKIP_LINE 正则 4 处裸 `(` 未转义（PatternError 模块导入即炸，也挡 pg-regress 家族再转换）；main 加第三参 expected 目录（sql/expected 分离布局支持） | ✅ 14/14 文件 541 语句（**226 error 期望** + 361 queries）→ corpus/pgvector-slt，挂 rotate_pgvector（3/夜，5 夜一轮） |
| corpus/repro 挂轮换 | 106 个历史 bisect 复现语料从"无固定线静默资产"转周期回归 | ✅ 挂 rotate_repro（5/夜，22 夜一轮） |
| 夜巡调度修复 | 确诊：rotation(45min 门)/slt_corpus(30min 门) 排第 14/12 位，连两晚被 fuzz(41 任务无门)+proptest(43 无门)+fuzz_deep(300min 门) 挤到 deadline 尾部跳过 | ✅ 组序提前：rotation 第 8 / slt_corpus 第 9（light_benches 后、tpch/heavy/fuzz_deep 前）；fuzz_deep 高门保持（设计即余量型） |
| 轮换门升级 | 观察期维持——mismatch 阻断门（slt_gate_pinned）已带，rotation 面继续观察误报率 | ⏸ 按用户口径"再观察几轮" |

接线后夜巡：16 组 159 任务；rotation 七 suite（crates/sqlite-slt/pg-regress/tidb/mysql-suite/pgvector/repro）dry-run 全绿。
pgvector 冒烟（bit/cast 两文件过 runner）与 SET 回归同被 sql-compat 断窗挡，窗开首夜连坐验证。

过程注记：修组序动的是 tasks.json groups 数组顺序（watch 脚本按序遍历，组门求值时实时算剩余时间——提前后即使后段大组吃满，rotation/slt 在 8/9 位也能先行）。
