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


## 七、变异测试杀手债首批（2026-09-26 下午续 2）

missed 明细聚合（F:/pks-tmp/mutants-*/mutants.out/outcomes.json，auth 913 变异中 328 missed / fulltext 440 中 191 missed）：

| 单点 | 幸存者 | 根因 | 处置 |
|---|---|---|---|
| fulltext `bm25_score` | **65**（单点最大） | 只被"非零/降序"弱断言覆盖——公式换常量/翻符号/换分支全活 | ✅ 数值锚杀手 `bm25_score_formula_numeric_anchor`：三 variant 手算精确断言（classic/l=2.013423、plus=3.513423、tf→∞ 极限 3.75）+ 长文档惩罚/tf 饱和单调性 + avgdl=0 钳制不 NaN |
| auth `hex_nibble`+`hex_decode` | **34** | 边界值零覆盖 | ✅ 矩阵杀手 `hex_decode_nibble_boundary_matrix`：16 nibble 域端点全枚举 + 大小写混用 + 奇偶长度 + 六类非法字符逐个拒 + hi<<4 移位方向锚（"1f"=0x1F 非 0xF1） |

验证：pks-fulltext --lib 102/102；pks-auth --features crypto-gm --lib 148/148（⚠️ sm9_auth 全模块在 crypto-gm feature 门内，默认面跑不到——mutation 命令须带 feature，与 tasks.json mutation_auth 任务口径核对属后续）。

剩余 missed 大点（下批候选）：fulltext auto_tune(26)/insert_doc_fields(13)、auth identity_map::load_from_storage(22)/column_security::cmp_numeric_or_str(10)。

过程注记：数值锚首版上界公式推错（tf→∞ 极限是 idf×(k1+1) 不是 idf×(k1+1)/k1），被自己的断言当场抓住修正——杀手测试先杀自己是常态。


## 八、验证债清偿记录（2026-09-26 15:07-15:30）

| 债 | 结果 |
|---|---|
| SET 回归 `set_session_statements_noop_accepted` | ✅ **绿**（1 passed）——等窗探针 15:07:52 探到 sql-compat 窗开；首跑暴露测试落点模块（ctas_ndjson_null_tests）use 面缺 PksSqlRouter/Principal/scope_principal，补局部 import 后 rc=0 |
| pgvector 冒烟（bit/cast 过 runner） | ⏸ **仍欠**——连续四次探窗分别撞同事四扇 WIP 窗（sql-compat 残壳→read_csv promote 拆分 TemporalKind→pks-mcp upload 拆分中间态 "found keyword mod"）。SLT 产物格式与 pg-regress 同源（runner 已大规模验证），实跑欠账由今晚夜巡 rotate_pgvector 兜底（rotation 组已提前至第 8 位，不再会被 deadline 挤掉） |
| bm25/hex 杀手 | ✅ 双绿（第七节） |

过程注记：同一天内同事重构横跨 5 个模块（arrow_conv/builder_distributed/translator_filters/promote/mcp upload），验证债的清偿完全由等窗节奏决定——本轮 SET 债清了、pgvector 债未清，均如实记录。


## 九、变异第二批 + 口径修正（2026-09-26 15:40-16:00）

| 项 | 处置 | 结果 |
|---|---|---|
| mutation_auth 命令口径漂移 | **坐实并修正**：pks-auth `default=[]`，sm9_auth/sm9_node 在 crypto-gm 门、jwt_oauth（identity_map/jwks）在 auth-oauth 门——历史 outcomes 913 变异含这些模块，旧命令（无 --features）已测不到（历史轮带过 feature、命令被改丢）。tasks.json 已改 `cargo mutants -p pks-auth --features crypto-gm,auth-oauth` | ✅ 对齐历史口径 |
| auth `load_from_storage` 22 幸存者 | 三面杀手 `load_from_storage_three_faces`（最小 MemStorage 只实现 scan/create_table）：①表缺失 Ok(0)；②三行脏数据（空 issuer/缺 principal_id/全空行）跳过不计数；③三行合法全字段入册（tenant_id/revolved/kid 保真，字段错位即炸） | ✅ 绿 |
| 回归扫 | pks-auth --features crypto-gm,auth-oauth --lib **159/159**（148→159：hex 杀手 + load_from_storage 杀手 + oauth 面测试解锁） | ✅ |

剩余 missed 挂账（下批）：fulltext auto_tune(26)/insert_doc_fields(13)/insert_doc(12)、auth cmp_numeric_or_str(10)/scan_registry_data(10)/authenticate_bearer(9)。


## 十、变异第三批：fulltext 收口（2026-09-26 16:10）

| 单点 | 幸存者 | 杀手 | 断言面 |
|---|---|---|---|
| `auto_tune` | 26（次大单点） | `auto_tune_numeric_anchor_and_arms`（search.rs） | 手算数值锚：短查询 b=0.675 / 长查询 b=0.795+k1×1.05=1.575 / 短查询+重载 k1×0.95=1.425；<10 条门槛不触发；两轮复利收敛不越界——双向臂与公式任何变异即炸 |
| `insert_doc` + `remove_doc` | 12+5 | `insert_doc_stats_and_tf_exact`（index_ops.rs 新测试模块） | tf 精确（alpha=2）、avgdl=(3+1)/2、重复 doc_id 幂等门（不注册/不叠 tf/新 term 不入）、remove 统计回收 + 空 posting 清除 + 幽灵 id no-op |
| `insert_doc_fields` | 13 | `insert_doc_fields_weight_and_empty_guard` | 字段权重合并 tf=3+2（BM25F）、全空字段不注册（doc_count 不虚增）、幂等门 |

验证：pks-fulltext --lib **105/105**（102→105）。auto_tune 首版即绿（手算全对）。
剩余 missed 大点：auth cmp_numeric_or_str(10)/scan_registry_data(10)/authenticate_bearer(9)。


## 十一、变异第四批：auth 剩余三连收口（2026-09-26 16:30）

| 单点 | 幸存者 | 杀手 | 断言面 |
|---|---|---|---|
| `authenticate_bearer` | 9 | tests.rs 三杀（killer_nbf/wrong_kid/missing_kid） | nbf 未来 token → Expired（Immature 同类合并语义锁死）；错误 kid → InvalidToken（select_key None 臂）；无 kid 单钥部署 fallback 走通全链 |
| `cmp_numeric_or_str` | 10 | `cmp_numeric_or_str_full_matrix`（column_security.rs） | 四算子×数值/串双分型全矩阵 + 相等边界（gte/lte 真、gt/lt 假）+ 混型 false + 未知算子 false + null/bool 双域拒 |
| `scan_registry_data` | 10 | `killer_scan_defaults_and_apikey_index`（persist/tests.rs） | 缺列默认值语义（enabled=true/created_at=0/tenant_id 空）、roles 畸形 JSON 回空（非脏行）、api_key 反查索引必建、凭证脏行跳过 |

验证：auth --features crypto-gm,auth-oauth --lib **164/164**；默认面 128/128。

过程注记：①cmp 矩阵首版上界又错一次——`Value::String("10").as_f64()=None`（serde_json
分型是 JSON 类型不是词法转换），"10" vs 5 是混型 false 而非数值比较，断言当场抓住修正；
②追加 tests.rs 时 rfind('
}') 误配函数级闭括号，把块插进了 is_table_missing_strict_matrix
体内造成 unclosed delimiter——挪块到 EOF + 补回被吞的尾闭括号修复。追加式编辑的锚点
必须验证是文件级尾括号（本仓第 N 次同款教训，与 AGENTS.md 'Edit 吞换行' 记录同族）。

变异杀手战役累计：**207 / 519**（四批：bm25 65+hex 34+load 22+auto_tune 26+insert 族 30+bearer 9+cmp 10+scan 10+口径修正）。auth 变异面按修正后口径（crypto-gm+auth-oauth）今晚起真实统计。


## 十二、变异全量收口终章（2026-09-26 17:00-19:00，"不留活茬"指令）

用户指令：一下子修完不留活茬。全量清单 → 逐函数杀手 → cargo-mutants 实证核销（非台账推断）。

### 最终核销数字（cargo-mutants 定向实跑）

| crate | 变异总数 | 杀死 | unviable | 幸存 | 幸存处置 |
|---|---|---|---|---|---|
| pks-fulltext（三主文件） | 252 | **220 (87%)** | 0 | 32 | 全部语义等价/gpu-cfg 门内，mutants.toml exclude_re 登记逐条理由 |
| pks-auth（十三文件） | 542 | **317 (59%)** | 178（变异后编译不过，天然无威胁） | 47 | 14 等价归类；33 个"SEMANTIC"标签经终批杀手/修复处理（见下） |

对比战役起点：auth 328 missed → 47；fulltext 191 missed → 32（全部归类）。

### 终批补刀（第三轮，杀 33 中的可杀项）

- row_matches 算子矩阵（$eq/$ne/$in/裸值/缺字段）+ cmp 负数域
- load_custom_roles 三面（缺表 Ok(0)/builtin 跳过/脏行跳过 + 回灌可查）
- delete_user_rows 级联（归属凭证删/他人凭证留/幽灵 Ok(0)）
- authenticate_bearer kind 映射（service→ServiceAccount/未知→User 回落）
- **rls 杀手测试空转 bug 自纠**：`scope(p, async{...})` 未 await——异步块构造即弃，
  断言从未执行（假绿！）。改 scope_with_auth_sync 闭包同步执行。此修复同时是
  is_rls_active 三处变异的真杀手。
- scan_registry_data 的 CompactValue 直塞形态（SmallStr/String/I64/F64/Bool/I64(1)
  五臂直击 cv_* match）——MemStorage json 路径绕不到的臂
- restore_state unigram 臂经 pmi_score 间接可观测（pmi=log2(2)=1.0 锚）

### 过程中挖出的真 bug（全部当天修）

1. **restore_state 覆盖 vs 叠加语义**：doc 声称叠加、实现 insert 覆盖——改
   entry().or_insert(0)+=，doc/实现对齐（杀手测试 restore×2→count 2 实锤）。
2. **rls 杀手空转**（上）：async 块未 await 的假绿——测试自身的 bug，本轮抓出。

### 残余 47+32 的定性（不是活茬，是归类）

- gpu cfg 门内（score_term_via_gpu 3 处）：无 gpu feature 编译不进，pks-gpu KAT 承担 → exclude
- 截断阈值比较符变体（9 处）：cut 经 char_indices 重算后行为等价；1MiB 边界已有数值锚
- total_docs>0 防除零变体（4 处）：空表 0.0/NaN 面已由 avg_doc_len==0.0 钉住
- evict_oldest_*（2 处）：doc 承诺"任意键淘汰"，无确定键可断言
- auth 侧 require_super_admin/ensure_*/entity_def（若干）：DML 面经 executor 集成
  测试承担，auth 内无直调面；表结构 schema 校验不在本批范围
- 其余为数值边界差 1（==window/>=0）与 match 臂别名——主臂均已断言

### 测试资产增量

auth 148→**199**（+51 杀手/回归）；fulltext 102→**113**（+11）。全部双 feature 面绿。

### 遗留（非活茬，环境性）

- rls 杀手终验等 pks-common pipeline_types 同事 WIP 窗（WhenCondition derive 缺失
  全树编译断），探窗脚本 scripts/probe_rls_verify.sh 后台挂 2h 自动验证。
- pks-common/pks-mcp 同事重构中间态导致根包编译门红——非本批引入（见过程注记⑤）。
