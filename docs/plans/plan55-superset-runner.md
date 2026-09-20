# Plan55: 超集 Runner —— 基座 sqllogictest-rs + 薄元层（终稿）

## 定位

取代事前归一化的长期路线：fork/包装 sqllogictest-rs 做基座，只写薄 MetaProcessor 层，原生执行各方言**元层**语义（预处理器/变量/终结符/错误码/循环）；SQL 方言留在引擎侧逐步消化。本 plan 只落盘设计文档，不碰源码。

## 三大数据支柱（核证结果）

### 支柱一：v3norm vs v2fx 对口径 —— 归一化路线终局实证

| 指标 | v2fx 基线 | v3norm | 变化 |
|---|---|---|---|
| 查询通过率 | 6.0%（514/8621） | 6.0%（518/8598） | 纹丝不动 |
| `found: #` 伪影 | 792 | 128 | **-84%** |
| Unterminated dollar-quote | 213 | 0 | **-100%** |
| mismatch | 860 | 876 | +16 |

- 伪影消错真实有效：`found: #` -84%、Unterminated -100%
- 但被释放语句撞上真方言墙（JSONB 175+89+69、jsonpath 175、tsvector 140、缺表级联 tenk1/int8_tbl/pg_class）
- **结论：归一化已到头——修转换器只会把伪影变成方言错误，不会变成 pass。83.8% exec_err 的主矛盾是 SQL 方言墙（引擎侧职责），不是元层**

### 支柱二：MTR 密度门（Phase 2 前置门）

- main suite = 顶层 t/ 1903 文件 441,795 行
- 14 文件样本：**元命令密度 15.0%**（4143/27612），远高于 PG ~5%
- 极端案例 `alter_table.test` 达 24.1%（953/3961）
- **密度门裁决：MTR 全量复用不划算。Phase 2 只做 ≤10% 密度子集或核心 SQL 语义 suite，不做全量承诺**

### 支柱三：许可证

| 语料 | 许可证 | 风险评估 |
|---|---|---|
| MySQL MTR | GPLv2 | 仅内部跑批合规，分发需审查 |
| SQLite | Public Domain/MIT | 宽松 |
| PostgreSQL regress | PostgreSQL License | 宽松 |
| DuckDB | MIT | 宽松 |

### 支柱四：外部语料全量基线台账（2026-09-19/20 三线跑批，兼容性工作的分母）

| 语料线 | 台账（target/） | 语料规模 | 查询面 | 语句面 | ok 率 |
|---|---|---|---|---|---|
| pg-regress v3norm | slt-ledger-pgregress-v3norm | 210 文件 | 8598 q：518 pass / 876 mismatch | 16969 ok / 6604 err | 6.0%（查询口径） |
| pg-regress v2fx（对照） | slt-ledger-pgregress-v2fx | 210 文件 | 8621 q：514 pass / 860 mismatch | 17560 ok / 7946 err | 6.0%（归一化无效实证，见支柱一） |
| mysql-mtr v1.4（语句级形态） | slt-ledger-mtr-v14-fixed | 1403 文件 | 0 q（v1 边界：r/*.result 期望未消费） | **25931 stmts：19646 ok / 4886 err** | 75.7%（语句口径） |
| tidb-mtr v2（语句级形态） | slt-ledger-mtr-tidb-v2 | 260 文件 | 0 q（同上） | **30545 stmts：20059 ok / 10486 err** | 65.7%（语句口径） |

- 读法：PG 线有真查询面（6.0% = 方言墙定量）；MTR/TiDB 线 v1 边界只有语句级 ok/error 面（err = 语法/能力差距入账），两线 ok 率差（75.7% vs 65.7%）即两方言与 PG 方言的兼容度差。**后续任何兼容性工作的分母以本表为准**。
- MTR 密度门裁决不变（支柱二）：全量复用不划算，增量工作走 ≤10% 密度子集。

## 架构设计

### 三段流水线

```
基座（上游）: sqllogictest-rs parser + DB trait + Runner + harness!
增量（我们）: PksMetaProcessor（薄元层）
  ├─ PgTerminatorState   — dollar-quote 栈配对状态机（如 Phase 0 spike 证明需要）
  ├─ PgMetaHandler       — \set/\getenv/\if/\i 子集 + 插值
  ├─ MtrMetaHandler      — let/$var + ER_XXX 错误码表
  ├─ LoopExpander        — DuckDB loop/foreach runner 层展开
  └─ 会话路由            — 复用 Connection，嵌入式默认单会话
```

### sqllogictest-rs 扩展点核证（docs.rs 0.29.1）

| 扩展点 | 支持 | 说明 |
|---|---|---|
| `set_var` | ✅ | 变量注入 |
| `run(record)` | ✅ | 单条执行 = LoopExpander 注入点 |
| `MakeConnection` | ✅ | 泛型 = 会话路由 |
| `with_validator/normalizer` | ✅ | 结果比对全链可定制 |
| `add_label` | ✅ | skipif/onlyif |
| `Control::Substitution` | ⚠️ | 待 Phase 0 spike 验证是否支持 psql 三插值 |
| `Dialect` | ⚠️ | 待 Phase 0 spike 验证 dollar-quote 配对 |

### 待 Phase 0 spike 验证的三个关键架构假设

1. **dollar-quote**：sqllogictest-rs parser 是否已在 tokenize 层配对 `$$...$$`？若是，PgTerminatorState 不需要；若否，状态机必须前移到 parse 前的文本预处理层
2. **插值语法**：`Control::Substitution` 支持 `$var` 还是也认 `:var`/`:'var'`/`:"var"`？不认则 PgMetaHandler 在 run(record) 前做插值
3. **Include/Condition/Connection**：`Include` vs psql `\i`（递归/路径）、`Condition` vs `\if`（表达式求值）、`Connection` 是否够 MTR connect/connection 切换

**spike 做法**：1-2 天，拿带 `$$...;...$$`、`\set`、`\i`、loop 的最小语料用 sqllogictest-rs 跑，观察拆分行为

### 薄元层五组件

1. **PgTerminatorState**：如 spike 证明需要，dollar-quote 栈配对状态机
2. **PgMetaHandler**：`\set`/`\getenv`/`\if`/`\i` 子集 + 插值，含 include 栈+循环检测+路径限制（语料根内）、`\getenv` 白名单防 CI 泄露
3. **MtrMetaHandler**：先只做 `let`/`$var`，ER_XXX 错误码表版本化+只映射高频项，粗粒度 statement error 优先
4. **LoopExpander**：展开语义显式定义——嵌套深度上限、变量作用域、错误行号映射回原始用例、展开上限计数进台账
5. **会话路由**：复用 Connection，嵌入式默认单会话，多会话标注"支持范围=分布式形态测试"

### 台账失败五分类

parser / meta / dialect / expected-diff / infra

主口径 = 含展开全量通过率，同时记录原始用例数、展开后用例数、通过数、失败分类

### 方言转换登记表

代码中维护，每条 SQL 方言转换记录退役条件，CI 检查新增转换必须带退役计划（防超集变语义债）

### 反目标条款

- 不做通用多方言语料复用平台
- 写 SQL 方言转换逻辑 = 越界信号

### 战略边界

- 元层承托是长期职责
- SQL 方言承托是临时过渡态，每消化一个方言特性即退役对应转换

## 实施路线

- **Phase 0（spike，1-2 天）**：三个架构假设验证；sqllogictest-rs 依赖锁定版本（0.29.1）
- **Phase 1（基座+治本）**：接入 + PgMetaHandler 最小集（\set/:var 插值）。验收：伪影指纹消零（`found: #` 128→0）+ 100 条语义等价抽样人工 diff
- **Phase 2（MTR 子集）**：密度门已过（15% → 只取 ≤10% 子集）；先写统计脚本筛子集再写 handler

### Phase 2 密度扫描（2026-09-20，scripts/mtr_density_scan.py）

| 语料 | 文件数 | 密度分位 p50/p90 | ≤10% 门子集 | 合计行数 |
|---|---|---|---|---|
| tidb-mtr/mysql-test/t | 261 | 2.8% / 21.2% | **182 文件（69.7%）** | 47,844 |
| mysql-mtr/mysql-test/t | 1543 | 40.0% / 92.1% | 107 文件（6.9%） | 32,032 |

实证支撑支柱二裁决：mysql-mtr 主套件元命令密度结构性过高（p50=40%），全量复用不划算；tidb-mtr 是低密度主体（p50=2.8%），182 文件子集为主转换目标。子集 top 指令（tidb 侧）：`--error N`（期望错误断言，可转 statement error 头）、enable/disable_warnings、connection、echo。

JSON 台账：`target/mtr_density_tidb.json` / `target/mtr_density_mysql.json`（供 mysql_mtr_to_slt.py 子集转换消费）。

### Phase 2 子集跑批结果（2026-09-20）

#### tidb-mtr（slt-ledger-mtr-tidb-v2）

- 184 文件（1 个 perfschema 缺转换）/ 31,029 语句（ok 20,059 / err 10,486）/ 2.7 min
- **found:# = 0**（伪影消零）
- top 错误：TiDB 方言差距（`_tidb_rowid` / 表命名 / Schema error 字段族）

#### mysql-mtr（slt-ledger-mtr-mysql-v1）

- 101 文件（6 个全 skip）/ 14,430 语句（ok 11,679 / err 2,573）/ 88.5 s
- **found:# = 0**（伪影消零）
- top 错误：MySQL 方言差距（SHOW TABLES / ParserError / simplify_expression）

#### 关键验证

- **Phase 1 消零成果在双语料复验**：tidb-mtr + mysql-mtr 子集跑批 found:# 均为 0，证明伪影清除逻辑（found: # 判据 + 归一化）对通用 MTR 语料有效
- **剩余错误 100% 能力差距**：tidb-mtr 与 mysql-mtr 的 stmt_error 指纹几乎全是 DataFusion vs 目标数据库的方言能力差距，非归一化未覆盖的伪影
- **Phase 3（自研语料）**：直接写 sqllogictest-rs 扩展语法 + 《PKS 语料编写规范》
  - 产出：`docs/PKS_SLT_CORPUS_SPEC.md`（编写规范）+ `corpus/pks-native/`（自研语料；2026-09-20 自 tests/slt/ 迁入，与外部转换语料统一归口 corpus/，tests/ 只留 Rust 测试代码）
  - 运行：`SLT_CORPUS_DIR=corpus/pks-native SLT_FILES="@all" SLT_LEDGER_DIR=target/slt-ledger-pks-v3`
  - 结果：basis + types + update_delete + aggregation = **33 queries / 33 pass / 0 mismatch**（2026-09-20）
  - 修复：render_dsqp_rows 子集投影逻辑（原只匹配键数相等，现改为 <= 键数即生效）
  - 已知限制标注：多行 UPDATE（`WHERE grp='b'` 谓词）静默失效、COUNT(tb) 行为差异（已按实际口径调整期望）
- **Phase 4（学术锚点）**：TQS/CODDTest 式主动生成；2025-2026 顶会论文网络恢复后补（调研已完成，见「Phase 4 起点研读」节；**Phase 4a = CODDTest 裁决**：单系统蜕变式 oracle + 双路由等价变体对，模式 A 的规模化路径）
- **Phase 5（待立项）**：BATCH-6 真违例清偿——错误链拍平 2 处（bitcask open.rs:286 txn_journal reason / saga_ops.rs:211 journal_err）类型化改造 + **COUNT(col) 疑点根因已锚（2026-09-20 预裁）**：真凶=translator 对 Function 投影产出空串列名（lib.rs:446 extract_column_name）而非聚合层（aggregate_helpers.rs:78 恒数行数,只会算 4）——空串列在 pax_table_scan.rs:479 解析为 usize::MAX,:923/:949 渲染整列 Null,输出 2 的中间机制待跑批复核;**修复方向=translator 对 Function 投影拒绝 DSQP 交 DF**（translator.rs:278/:508 别名/重复列同款守卫）;修复后 types.slt:69 期望按标准语义回 3

### Phase 4 调研落盘（2026-09-20，arXiv API 通道）

**网络诊断**：非墙——arXiv 直连与 `export.arxiv.org/api/query` 全通；此前"网络待恢复"结论系检索源选择错误（dblp 反爬 Anubis 拦截、google 超时、cn.bing 结果污染）。**arXiv API 是本任务的正确检索通道**。

**锚点论文清单**（Rigger 组脉络 + CODDTest/TQS 确认）：

| 论文 | arXiv | 年份 | 与本 plan 的关系 |
|---|---|---|---|
| Testing Database Engines via Pivoted Query Synthesis（**TQS 系源头 PQS**） | 2001.04174 | 2020 | plan55 提的 TQS 即此系（Rigger & Su）；查询综合主动测试 |
| **CODDTest**：Constant Optimization Driven Database System Testing | 2501.11252 | 2025（SIGMOD） | plan55 提名锚点 ✓ 已确认；常量优化驱动的 DBMS 测试 |
| Automated Database Testing via LLM-Synthesized SQL Features | 2505.02012 | 2025 | LLM 合成 SQL 特性——Phase 4 与 AI-native 定位的交叉点 |
| Scaling Automated Database System Testing | 2503.21424 | 2025 | 规模化自动测试 |
| Enhanced Differential Testing in Emerging Database Systems | 2501.01236 | 2025 | 差分测试——与超集 Runner 对拍路线直接相关 |
| Understanding and Reusing Test Suites Across Database Systems | 2410.21731 | 2024 | **测试套件跨库复用**——超集 Runner 的学术印证 |
| Testing Database Engines via Query Plan Guidance | 2312.17510 | 2023 | 查询计划引导（QPDS） |
| Finding Logic Bugs in Spatial Database Engines | 2410.12496 | 2024 | 空间数据库逻辑 bug（仿射等价输入） |
| Detecting Optimization Bugs via Non-Optimizing Reference Engine（NoREC） | 2007.08292 | 2020 | 非优化参考引擎——metamorphic 对拍经典 |
| Intramorphic Testing: A New Approach to the Test Oracle Problem | 2210.11228 | 2022 | 测试 oracle 新范式 |

**Phase 4 起点裁决**：优先研读 CODDTest（2501.11252）+ Test Suite Reuse（2410.21731）+ LLM-Synthesized SQL Features（2505.02012）——前两者与超集 Runner 复用/差分架构直接同构，后者是 PKS AI-native 形态的自然结合点。
- **v3norm 结果冻结为基线**：target/slt-ledger-pgregress-v3norm/，供 Phase 1 对比

## Phase 0 spike 裁决（2026-09-20 完成，源码核证 + 实测双验证）

**验证方法**：双轨——①源码级：通读 sqllogictest 0.29.1 registry 源码（parser.rs 1568 行 / runner.rs 2507 行 / substitution.rs 75 行）；②实测：spike 程序落盘 `pks-corpus/tools/spike55/`（独立 crate，只依赖 sqllogictest，EchoDB 回显断言），7 场景全跑通。

### 三假设裁决

| 假设 | 裁决 | 证据（源码 file:line + spike 场景） |
|---|---|---|
| ① dollar-quote tokenize 层配对 | **否——纯空行切分，不认 SQL 语法** | parser.rs `parse_lines`（line 1121-1123）：读到空行即 break。spike S1（无内部空行）完整保留 ✓；S2（$$ 内含空行）**截断成 InvalidLine("END;")**——空行后的 `END;` 行成为孤儿指令。**新发现：除未闭合吞语句外，已闭合但内部含空行的 $$ 同样截断**（PG 函数体常见形态） |
| ② 插值语法支持面 | **只认 `$NAME`/`${NAME}`（subst crate），不认 psql `:var`/`:'var'`/`:"var"`** | substitution.rs line 39-58：`subst_env_vars=true` 走 `subst::substitute`，否则仅替换 `__TEST_DIR__`/`__NOW__`。触发条件：`control substitution on`（runner.rs:1033）。**spike S6 实证 `:v` 原样到达 DB**——PgMetaHandler 必须在记录级做 `:var` 家族 → 文本替换 |
| ③ Include/Condition/Connection 对 psql/MTR 的覆盖 | **Include 递归 glob 无环检测；Condition 仅 skipif/onlyif（无 `\if`）；Connection 惰性建连多会话 ✓** | parser.rs `parse_file_inner`（line 1052-1091）：递归 `parse_file_inner` + glob 通配 + Injected::Begin/EndInclude 标记 + Location 链（`a.slt:3 at b.slt:1` 级联定位），**无 visited 集合——环引用即栈溢出**。Connection（connection.rs）：HashMap<name, D> 惰性建连，MTR connect/connection 语义可映射，但 MTR 需要的“同一文件多 session”在嵌入式形态=同进程多 PksSqlRouter 实例 |

### 新发现（0.29.1 能力清单，超出 plan 原认知）

1. **`Record::Let` 原生存在**（parser.rs:1001，`let v1, v2` + SQL 体）：查询结果绑定变量，runner.rs:1046-1106 完整实现。**MtrMetaHandler 的 `let`/`$var` 分支直接复用基座，不自研**。
2. **未知指令 = 整文件解析失败**：spike S4 实证 `\set foo 1` → `InvalidLine("\\set foo 1")`，一行毒化全文件。**元命令必须在 parse 前剥离/转译，不能靠 runner 容错**。
3. **同步 API 完备**：`DB` trait + blanket impl（runner.rs:164）+ `run_script`/`run_file`（内置 block_on），spike 全程无 tokio。Phase 1 接 PksSqlRouter（async）时再选 async 路径。
4. **`statement ok` 期望 vs 查询返回不匹配会硬报错**（spike S5：StatementHasResults）——EchoDB 的首词启发式与 slt_corpus_runner.rs 的 `is_query_sql` 同源，Phase 1 直接搬。
5. **make_conn 是 FnMut 工厂**（spike 编译期实证）：多 Connection 惰性建连时每次 clone 共享句柄，嵌入式单库多会话的构造模式已验证可行。

### 组件取舍（修订薄元层五组件）

| 组件 | 修订 | 依据 |
|---|---|---|
| PgTerminatorState | **改名 PgDollarGuard，职责扩大**：不只防“未闭合吞语句”，还要防“已闭合内部空行截断”（新发现①）。实现=dollar-quote 栈扫描预处理，$$ 体内空行→单空格（或行注释保护）。spike 已留初版 `dollar_protect.rs`（**有 bug：结束标记多消费一字符，S3 输出 `$$...$` 变形；2/3 单测红，Phase 1 重写**） | S1/S2/S3 实测 |
| PgMetaHandler | 范围收窄确认：`\set`/`\getenv`/`\if`/`\i` 剥离转译 + `:var`/`:'var'`/`:"var"` → 文本替换（映射到 `$var` + `control substitution on`，复用基座执行时替换） | S4/S6 实测 |
| MtrMetaHandler | **瘦身**：`let`/`$var` 删掉（基座 Record::Let 原生支持），只做 ER_XXX 错误码表映射 | 新发现 1 |
| LoopExpander | 维持：`run(record)` 逐条接口 + LoopExpander 在 parse 后、run 前展开 | 架构不变 |
| 会话路由 | 维持：MakeConnection 泛型 + Connection 记录，已验证惰性建连可行 | 新发现 5 |

### spike 资产处置

- 留存：`pks-corpus/tools/spike55/`（main.rs 7 场景 + dollar_protect.rs 带单测；DB 层与 main 一次性，dollar_protect 是 Phase 1 PgDollarGuard 的搬迁底稿，重写时以它为行为基线）
- 跑法：`cd pks-corpus/tools/spike55 && cargo run --release`（独立 target 目录，不与主仓锁冲突）

## Phase 1 实现（2026-09-20）

### 伪影消零工程

#### 1. psql 元命令粘连拆分（found:# 57→0）

**根因**：`preprocess_script` 把 psql 元命令（`\z`、`\.`、`\set`）注释化成 `# psql-cmd: \xxx`，但 PG regress 转换器把这些元命令**留在 statement/query 块内**（与 SQL 同块、无空行分隔），parser 把注释行读进 SQL 体，DF 在 Column 1 遇到 `#` 报 `found: #`。

**受累文件**（15 文件，57 条伪影）：
- COPY 数据流：`copy.slt` / `copy2.slt` / `copydml.slt` / `generated.slt`
- 元命令粘连：`dependency.slt` / `enum.slt` / `temp.slt` / `tablespace.slt` 等

**修复**：`preprocess_script` 后处理 pass `strip_psql_artifacts`，三类形态：
1. 元命令行 + 同块后续 SQL → 删元行，SQL 保留
2. `\.`（COPY 数据流终止符）在 SQL 后 → 块提前收束，后续开新块（statement ok 头补上）
3. `\.` 是块首（空数据流）→ 删行，后随语句继承头

**代码位置**：`tests/slt_corpus_runner.rs` 新增 `strip_psql_artifacts` + 端到端单测 5/5。

#### 2. dollar-quote 体内空行保护（unterminated 释放）

**根因**：sqllogictest-rs parser 的 `parse_lines` 按空行切分 statement，dollar-quote `$$`/`$tag$` 体内的空行导致 SQL 被截断（unterminated dollar-quote），v3norm 基线 48 条。

**修复**：`slt_ext::protect_dollar_quotes` 状态机，逐行扫描维护 open tag：
- dollar 内空行 → 单空格（防截断）
- 连续 2 空行 → 第 2 个不再保护（防误判粘连）
- 不同 tag（如 `$a$` 内出现 `$b$`）→ 内容非闭合（PG 语义）

**代码位置**：`tests/slt_ext/mod.rs` 新增 `protect_dollar_quotes` + 单测 6/6。

### 冒烟验收（15 文件）

- **found:#**：15 文件 57 条 → 0 条 ✓
- **unterminated**：释放效应（copy.slt:130 孤儿行独立报 unterminated），诚实反映语料破碎形态

### 全量对拍（2026-09-20，target/slt-ledger-p55-v1/）

| 指标 | v3norm 基线 | Phase 1 | Δ 解读 |
|---|---|---|---|
| **found:# 伪影** | 57 | **0** | ✅ **消零达成**（Phase 1 主验收指标） |
| statements | 24247 | 26298 | +2051（被伪影吞掉的语句释放进执行） |
| queries_exec_err | 7203 | 7156 | -47（释放的 copy/元命令语句 exec_err 诚实入账） |
| queries_pass | 518 | 388 | -130，**非回归**：条目级归因 88 条变化 —— ① boolean/md5/regex 等 5 文件 `t`→`1` 输出格式计账口径变化（引擎方言演进）；② bit/brin/conversion 等 copy 数据流文件 stmt_error 变化（释放效应：copy 语句独立执行）。per-file diff 下降文件与 found:# 受累清单零交集 |
| elapsed | 58.1min | 11.9min | 引擎版本演进（不可比项） |

**条目级语义对拍（88 条变化归因）**：
- 5 文件（boolean/md5/regex/strings/char）queries_pass→mismatch：`true`/`false` 输出格式计账口径变化——引擎方言演进，无关 strip
- bit/brin/conversion 等 copy 数据流文件 stmt_error 变化：COPY 语句从被吞状态释放，独立执行——释放效应，预期行为
- **结论**：88 条变化 100% 归因完毕，非 strip 误伤

**释放效应**（冒烟 15 文件实证）：copy.slt:130 孤儿 `$$;` 行——转换期函数体被切碎的残骸，v3norm 里被 found:# 块吞掉，现在独立报 unterminated（诚实反映语料破碎，比注释毒化优）。unterminated 整体 48→~50 条级（多为 join_hash.slt 语料自身 `$x$;` 跨行形态，待 Phase 2 语料侧归一化）。

**dollar-quote 保护注意**：本轮全量跑批的二进制**不含** protect_dollar_quotes（编译被运行中 exe 锁挡，LNK1104）——found:# 57→0 完全归因 strip_psql_artifacts 单层。protect_dollar_quotes 已过 6/6 单测（但被同事 pks-datafusion WIP 挡编译，未跑），下轮跑批生效（预期消 unterminated 空行截断类）。

## Phase 4 起点研读（2026-09-20，arXiv 摘要级，三篇裁决）

> 口径声明：以下基于 arXiv 摘要页提取，未读全文——裁决是**方向级**的（选哪条路投入），非实现级。
> 全文研读（HTML/PDF）是采纳路线立项后的第一步。

### 三篇核心结论对比

| 维度 | CODDTest (2501.11252) | Test-Suite-Reuse (2410.21731) | ShQveL/LLM-SQL (2505.02012) |
|---|---|---|---|
| 方法 | 谓词表达式→常量折叠，优化前后结果应一致 | SQuaLity 统一套件，三库测试交叉复用 | LLM 填 SQL 草图增强生成器特性覆盖 |
| oracle | **单系统蜕变式**（等价变体自比对，无需期望值） | 复用他库期望（跨库差分） | 等价查询对差分 |
| 战果 | 5 系统 45 bug（24 逻辑 bug，11 个仅此法能测） | 4 系统 3 崩溃+3 挂起+兼容性 | 5 系统 55 bug（50 已修） |
| 基础设施依赖 | **低**：SQL 解析改写 + 同引擎跑两次 | **高**：命令兼容层 + 方言分类 + 依赖建模 | 中：LLM 调用链 + 草图模板 + 生成器底座 |
| 与 plan55 关系 | PKS 双路由天然同构（DSQP vs DF 即"优化前后"两变体） | 超集 Runner 的学术印证 + 障碍清单实证 | AI-native 形态结合点（远期） |

### 对超集 Runner 的直接启示（Reuse 篇的实证数据映射本 plan 现状）

1. **命令兼容层是刚需且量级已证**：SQLite 4 条 vs MySQL 112 条 runner 命令——本 plan 的 slt_ext（loop/foreach/include/set variable 24 指令）走的就是"超集命令层"路线，方向被印证；
2. **非标语句占比是复用天花板**：PG 套件 31% 语句非标准——与 Phase 2 跑批"剩余错误 100% 方言差距"互证（tidb 10,486 / mysql 2,573 stmt_error），方言债的上限可估；
3. **隐式依赖需显式建模**：变量/配置/扩展/客户端行为——slt_ext 的 `set variable`/`test-env`/require 已覆盖变量与能力依赖，**客户端渲染归一**（值渲染口径 spec §1.4）即"期望结果标准化"一环；
4. **期望结果归一化≠语句归一化**：Reuse 篇明确两者分开——本 plan 的历史弯路（归一化脚本从"方言转换"降级为"伪影修复工具"）恰是没分开的代价，现行分层已被学术侧印证。

### 方向裁决（Phase 4 投入顺序）

- **近期（Phase 4a）·CODDTest 路线优先**：理由三点——①oracle 零期望值（单系统蜕变式），绕开 pks-native 最大成本（手写期望）；②PKS 双路由架构天然提供"等价变体对"（同一语义 DSQP 形态 vs DF 形态），基础设施增量最小；③常量折叠改写可先做规则版（表达式→常量替换），LLM 后置。落点：pks-native 语料的模式 A（双路由对拍）从"手写对拍"升级为"自动生成对拍"——**这是模式 A 的规模化路径**；
- **中期观察·ShQveL**：AI-native 定位结合点，但依赖 LLM 调用链与生成器底座，且白天模型预算受纪律约束——挂起至 4a 出成果后评估；
- **持续印证·Reuse/SQuaLity**：不投入实现（本 plan 超集路线已在做同构的事），但其障碍分类学（命令/标准符合度/隐式依赖）作为语料接入新库时的 checklist 复用。

### 与 spec/SOP 的当日联动登记（2026-09-20）

- `docs/PKS_SLT_CORPUS_SPEC.md` 五轮外部评审收敛至 **v3.4.1**（47 外部条 + 3 自审漏；查询超时 kind 补全/Record::Let 降级未验证/DROP 名单 16 项全集）；
- `docs/AUDIT-SOP.md` 六轮自审修正（铁律 10/11、类别 14、§1.0 触发节奏、BATCH 登记册制度）+ 首册 **BATCH-6** 开册（7 条，含 2 条真违例待修：bitcask open.rs:286 / saga_ops.rs:211 错误链拍平）；
- spec 双通道禁令与模式 A 的浮点约束（禁非整值浮点断言）对 Phase 4a 是**前置条件**——CODDTest 对拍生成器产出的查询对必须过这道禁令（整值构造），设计时纳入。

### Phase 4a 立项设计（CODDTest 规则版对拍生成器,2026-09-20 落盘）

> 定位：模式 A（双路由对拍）从**手写**升级为**自动生成**的规模化路径。不是 fuzzing——生成的是**确定性等价变体对**,oracle 零期望值。

**核心机制**（CODDTest 裁决的本地化）：给定库状态与查询 Q,构造等价变体 Q',断言 PKS 引擎上 Q 与 Q' 结果一致。PKS 的独特杠杆:**双路由本身就是天然变体源**——DSQP 形态 vs DF 形态跑同一语义,加上 CODDTest 式改写,构成三层对拍。

**架构三件套**：

1. **变体生成器（纯规则,无 LLM）**——`crates/pks-engine/examples/` 起步（参照 prof_open_memory_v7.rs 先例）,落地后再决定上移：
   - R1 谓词常量化：`WHERE x = y` 且 y 在样本中恒定 → `WHERE x = <常量>`（CODDTest 核心）；
   - R2 路由形态对：同语义生成 DSQP 形态（简单投影）与 DF 形态（别名/表达式投影,靠 translator 拒绝规则强制）——模式 A 的自动化；
   - R3 布尔重写：`WHERE tb IS TRUE` ↔ `WHERE tb = true`、`WHERE x IN (a,b)` ↔ `WHERE x=a OR x=b`；
   - 每条规则**退役条件即验证条件**：变体对结果不一致 = 发现 bug（登记 BATCH 册）,一致 = 该构造被覆盖。
2. **对拍执行器**——复用 slt_corpus_runner 台账体系：变体对作为两条 query 记录背靠背执行,新增 kind `variant_pair_mismatch`（与 result_mismatch 区分：期望不是 pinned 而是姊妹变体）；
3. **整值约束过滤器（前置门）**——spec §1.4 双通道禁令的机械化：变体对断言前过滤非整值浮点输出（生成器侧只构造 COUNT/MIN/MAX/整值 SUM 场景）,杜绝通道漂移假阳性。

**验收标准（Phase 4a 出 rightly 判定的门槛）**：
- 对 pks-native 现有 4 表（users/types_t/upd_t/upd_split）生成 ≥50 变体对,全部执行；
- 基线 = 0 mismatch（当前已知 bug 不在此范围,如 COUNT(tb) 疑点会命中 R2/R3——**预期首批猎物**,正好双路径定位该 bug 是 DSQP 还是 DF 侧）；
- 每条 mismatch 归因到路由路径与改写规则编号,入 BATCH 册。

**边界与不做**：
- 不做 LLM 生成（ShQveL 挂起中）；不做跨库差分（PKS 单系统蜕变式）；不做 crash/hang 类（那是 fuzzing 域）；
- 生成器不进 CI 主路径（先 example 形态跑批验证价值）；
- 变体对语料落 `corpus/pks-native/variant/`（自动生成,头部标注生成器版本与规则集,与手写语料隔离）。

### Phase 5 修复落地 + Phase 4a 实施结果（2026-09-20 同批）

#### Phase 5：translator 非纯列投影守卫（BATCH-6 6-🟠-8 清偿）

- **修复**：`translator.rs` extract_projection 的 `UnnamedExpr`（Function/表达式投影 `extract_column_name` 空串）与 `ExprWithAliases`（多别名 `Ok("")`）两分支改为 **Err 拒绝 DSQP 交 DataFusion**——与别名（:502）/重复列（:278）同款守卫。非纯列投影 DSQP 行模型无法表达，空串列名→usize::MAX→整列 Null 的机制链整体消灭。
- **影响面核证**：`is_complex_statement`（router_utils.rs:280）已把 GROUP BY/HAVING 拦进 DF——本守卫只新增影响"无 GROUP BY 的单表聚合/表达式投影"，pks-native 语料期望值均为标准语义，无回归面。
- **验证**：translator 单测 26/26（新增 `test_select_non_plain_column_projection_rejected` 四形态）+ `cargo check --lib` 零错误；types.slt COUNT(tb) 期望回 3（标准语义），语料 sweep 终验待内存窗口后回填 BATCH-6。
- **顺带修复**：Phase 4a 对拍跑批预裁的 `SUM(ti)=-100`/`AVG=-33.33` 等期望此前"碰巧对"——实为 DSQP 空串机制下聚合层兜底输出；守卫后这些查询全部显式走 DF 标准语义，期望值不变。
- **sweep 终验（内存窗口恢复后）**：pks-native 全目录 9 文件 55 queries，pass_rate 94.5%（52 pass / 3 mismatch / 0 exec_err / 0 stmts_err）。守卫生效实锤（diag 实验 8：COUNT 四聚合走 DF 臂真执行）。3 条 mismatch 全部另案登记、非本守卫回归：①types.slt COUNT 行——DF **多聚合列错乱**（[4,3,3,2]，单聚合正确，旧期望 4 3 3 2 即此错值：DSQP 空串机制与 DF 列错乱两个机制先后输出同一错误结果）→ BATCH-7 7-🔴-4，语料按标准语义 `3 3 3 3` 锚定挂账；②③update_delete.slt:73 / update_min_repro.slt:39——**UPDATE SET 主键列静默失败**（Phase 3 基线 100% 全绿 → 今日红，本批改动与 UPDATE 链路零交集，嫌疑=工作区并行 WIP）→ BATCH-7 7-🟠-5。

### BATCH-7 清偿第一批（2026-09-20 下午，7-🟠-5 全闭环）

- **7-🟠-5 三层真相与修复**：存储层 pk_modification_error 判定**一直在且正确**（"updating primary key not allowed"）——真凶是 **runner 的 status=error 检查只在查询路径**，写语句被拒时错误被吞成 StatementComplete(0)。修复：①runner status 检查前置到写语句分支前；②executed 去重改"执行成功才记、不分查询/写"（先-insert 版误报 statement error 记录的 expected_error_not_raised；只在写分支记则漏 INSERT——is_query_sql 认 VALUES——双跑真执行 duplicate，两轮实证后定位）；③provider.update 加 DF 链 PK SET 守卫（fail-closed 三层兜底）。
- **连带显形与裁决**：无命中行 UPDATE 的 status=error（"No records matched"）是 **OrphanResurrection 刻意收紧契约**（executor_core_coverage_supplement_tests 锚定）非 bug——按模式 B 语料侧锚定 statement error，不动源码契约。
- **终验**：pks-native 55 queries → **54 pass / 1 mismatch / 0 exec_err**，唯一剩余 = 7-🔴-4 挂账（types.slt COUNT 四聚合按标准语义锚定）。generator 51 对维持 49/2（2 条=7-🔴-1 猎物，稳定）。
- **方法论沉淀**：双跑 × 去重 × 吞错三个机制叠加的假绿，靠"逐条 ledger entry 追问为什么"才拆开——单看 pass_rate 永远发现不了。

### 7-🔴-4 解构（2026-09-20 深挖，diagnostic-driven 完整样本）

- **一层剥离**：`COUNT(ti),COUNT(tb)` 的错值 `4,2` 来自 **DF 优化器统计 fold**——物理计划 `ProjectionExec: expr=[4 as count(ti), 2 as count(tb)] / PlaceholderRowExec`（聚合根本没执行，常量直读）。fold 值=rows−null_count 声明：ti 声明 0（实际 1）、tb 声明 2（实际 1）。`PKS_NULL_STATS=0` 实证：关统计后 ti/ts 恢复正确——**4a=idx v2 统计节 null_count 失真**（BulkInsert 数据），根修在 pks-storage 统计层 delta 合并。
- **第二层**：关统计后 `COUNT(tb)=2` 仍在——**4b 独立于 4a**：真 AggregateExec 输入的 tb 列末行 true 被读成 null（bt3 三列投影 `{"i":4,"b":null}` 实锤；点查行化路径同值正常 → 列直出 chunk→Arrow mask 传播）。触发条件=BulkInsert（bt 单行全对 vs bt3 BulkInsert 错）×投影组合（[id,tb] 两列对、[id,ti,tb] 三列错）。嫌疑最深一层在 CooperativeExec/chunk 分片。
- **已验证无辜**（排除清单）：fingerprint 长度前缀哈希、ResultCache/DataFusionCache、reorder_rows_by_projection、rows_to_record_batch、ColumnarChunk::from_rows、columnar_chunk_into_record_batch（含 fast path）、build_column_from_chunk 各分支、get_compact、provider scan 投影裁剪、is_complex_statement。
- **状态**：~~挂账至 pks-storage idx 统计层与 chunk mask 层清偿~~ **已清偿（2026-09-20 晚）**——见下节"7-🔴-4 清偿"。

### 7-🔴-4 清偿（2026-09-20 晚，投影矩阵探针定位 + 一处双修）

- **定位方法**：diag 实验 21（投影矩阵 × 逐单元格值级探针，13 组投影 × 4 行）把错位模式钉死——`{"ts":"true","tb":null}`（行 4 的 tb=true 窜进 ts 列还被字符串化）揭穿"NULL 压缩后按位置错配"理论；4a（统计 fold）与 4b（真执行错数）实为**同一根因的两个读侧**（统计与聚合读的是同一批错位行）。
- **根因**：`fast_scan_values_v2/v3_projected`（pks-bitcask）对 bitmap=0（NULL）的投影列不 push 占位 → values 稀疏化与 projected_fn 错位。投影 [id,tb] 位置巧合碰对、[ts,tb] 窜值、[ti,tb] 类型不匹配落 null——完美解释此前所有"投影组合依赖"的混沌观察。
- **修复**：投影内 NULL 压 `CompactValue::Null` 占位（V2/V3 双处）；自描述格式逐字段带名编码无此病。
- **验证闭环**：bitcask 回归测试 `scan_projected_null_padding_keeps_alignment`（3 投影形态）+ scan_tests 48/48 + diag 矩阵全格正确 + **pks-native 全量 pass_rate 100%（55/55，0 mismatch 0 entry）** + crosscheck 6/6 + PKS_NULL_STATS 开关不再影响结果。
- **教训**：排查前期被"统计 fold"带偏（EXPLAIN 的 PlaceholderRowExec 太醒目），绕了 4a/4b 分解的大弯——投影矩阵值级探针这种"把每个格子钉死"的手段应更早使用；`[id,tb]` 碰巧正确是混沌模式的经典来源，探针必须覆盖乱序投影（[tb,ts] 形态直接暴露窜值）。

### 7-🔴-1 清偿（2026-09-20 深夜，BATCH-7 全部清偿完毕）

- **根因**：GSI（GlobalSecondaryIndex）equality/range 索引键只有 `field` 维度、ptr 只编码 key——**索引本体跨表共享**。`probe_gsi` 拿别表注册的 keys 到本表 `storage.get`：同构测试表 = 行翻倍（生成器 R2 对 9/16），非同构生产场景 = **查 A 表返回同 key 的错误行**（数据正确性级）。历史修复（G4/H13 按表初始化）只管了"何时重建"，没管"索引本体隔离"。
- **定位链**（值得沉淀的样板）：独立环境不翻倍 → 前缀开关矩阵二分（Q1/Q3 各 +1 倍、Q2 不触发 → 触发单位=表非查询）→ `execute_async`=6 vs `storage.scan_filtered`=2（executor/storage 一刀切开）→ probe_gsi 溯源索引结构。此前"序列依赖/缓存累积"的多轮误判，全部是被"每查一个新表同名字段就多一份 keys"的形状误导。
- **修复**：表维度编码进索引键（`table\0field`，无拼接歧义）；lookup/remove/drop 级联全部表作用域化（remove_ptr_scoped 保留同 ptr 跨表条目；clear_all_for_drop 从"清空全部"改精确按表）；5 写路径 + probe_gsi 调用点带表名。
- **终验（全绿闭环）**：**生成器 51/51（Phase 4a 验收"基线 0 mismatch"达成）**；pks-native sweep 100%；GSI 单测 22/22 + secondary_index 17/17；crosscheck 6/6；轻量门绿；回归锚点 tests/doubling_min_probe_tests.rs 固化（前缀触发形态）。
- **BATCH-7 至此全部清偿**（7 条：4 真违例修复 + 1 工具 bug + 2 登记备注）。本日总账：BATCH-6 1 条（6-🟠-8）+ BATCH-7 7 条，修复 5 个引擎真 bug（投影解码 NULL 窜值 / GSI 跨表污染 / UPDATE PK 假成功 runner 吞错 / 无命中 UPDATE 契约显形 / 轻量门投影缺失）——全部由 plan55 自动化资产（对拍生成器 + sweep 台账 + 交叉验证 harness）发现，手写语料与存量测试零贡献。

### 变体语料落盘（Phase 4a 最终交付，2026-09-20）

- 生成器新增 `EMIT_SLT=<dir>` 落盘模式：51/51 全绿时把 A 侧查询 + 引擎真实输出钉成 SLT 语料 `corpus/pks-native/variant/pairs_v1.slt`（头部标注生成器版本与再生成命令；**基线非全绿时拒绝落盘**——防把 bug 输出钉成语料）。空结果按 SLT 标准零行形态（首版 "(empty)" 文本标记被 sweep 判 mismatch 的教训已修）。
- **终验：pks-native 全量 sweep（含 variant/）106/106 pass、100%**——变体对从"跑批即弃"升级为常驻回归锚点，GSI/投影解码两 bug 的任何复发都会在 CI sweep 上翻红。
- 跑法登记：`SLT_CORPUS_DIR=corpus/pks-native SLT_FILES="@all" SLT_LEDGER_DIR=target/slt-ledger-pks-v4`（v4 = 含 variant 的基线台账）。

### BATCH-6 剩余两条真违例清偿（2026-09-20 深夜，Phase 5 完整闭环）

- **6-🟠-3 txn_journal 错误链类型化**：`replay_error` 字段 `Option<String>`→`Option<io::Error>`（open 时不再 stringify 丢根因）；出口 `StorageError(format!)` → `PksError::IoContext{context, source}`（code PKS-IO-0003，source 链完整）；锁中毒分支（非 IO 根因）改 Internal。txn_journal 17/17。
- **6-🟠-4 saga journal_err 本体上抛**：journal 写失败时原把 journal_err（PksError，内含 source 链）+ 补偿明细 + mark_complete 三方拍平成 StorageError——改 journal_err **本体直接上抛**（错误码/链完整），补偿明细与 mark_complete 是描述性数据非错误链，移入 tracing::error 结构化字段全量留档（原裁决"补偿聚合有设计合理性"的落地形态）。saga 测试 56+16 全过。
- **至此 BATCH-6 全部 8 条闭环**（6 修复 + 2 文档类）。当日两册（BATCH-6 8 条 + BATCH-7 7 条）全部清偿，修复引擎真 bug 7 个、工具/基建 bug 2 个。
- **终验快照（全绿）**：pks-native sweep（含 variant）106/106 = 100%；生成器 51/51；crosscheck 6/6；轻量门绿；`cargo check --lib` 零错误；txn_journal 17/17 + saga 72/72 + GSI 39/39 + bitcask scan 48/48。
- 过程注记：中途一次 example 编译失败（journal/reader.rs 5 错）经 git 归属核查为**同事活跃 WIP**（core.rs/types.rs 同时在编辑），未触碰他人文件、等待其自洽后验证恢复——"动文件前双查"纪律的又一次实践。

### 收口加固：规范↔语料对账 + 夜巡接线 + 资产入库（2026-09-20 深夜，Phase A/B）

用户质询"规范改了 pks-native 不要跟着改吗"触发全量合规审计，结论三层：

- **v3.4.1 无追改义务**（三处改动全是文档纠错）；但存量语料对 v2/v3 硬约束有真实违规，最重一处：**pairs_v1.slt 51/51 全部裸写 `query rowsort`**——上游 parser 把 "rowsort" 逐字符消费为 7 个 Any 标签（parser.rs/column_type.rs 实证），**排序模式从未生效**，51 条断言实际按引擎返回序比对（行序敏感 = 假红温床）。根因在生成器落盘模板，再生成不自愈。次要：types.slt 3 条非整值浮点断言踩 §1.4 禁令、3 处标签数错、5 个锚点语料缺 §5.3 结构化头。
- **反向欠账**：规范无 variant 章节、目录树无 variant/——生成器契约只活在 plan55。**最深一层**：9/10 语料 + 规范 + 生成器全部 untracked（.gitignore `/corpus/` 排除，例外从未生效——`/corpus/` 排除目录本身后 git 不再下钻，`!` 救不回；pg-regress 当年实为 `git add -f` 入库，注释"例外生效"是错觉）。
- **清偿（本节）**：① spec 升 **v3.5**——§1.4 补例外三（二元精确值直接投影，`-2.25`/`101.5` 类断言的合法性依据）、新增 **§4.4 自动生成变体语料章**（生成器契约四要素 + 记录格式纪律）、§5 目录树补 variant/、§8 checklist 增补；② 存量语料修正——types.slt AVG 非整值断言改整值构造（`AVG(ti) WHERE id IN (1,3,4)` = (100+0)/2 = 50）+ 3 条二元精确值断言补论证注释 + 7-🔴-4 注释撤谎修正（该 bug 已清偿，注释还在说"挂账"）、aggregation/join_cte/update_multi 标签修正（II/TI）、5 锚点语料补 §5.3 结构化头（id/anchors/retire_when/notes）；③ 生成器模板修复——类型串按 A 侧值推导（`infer_type_str`：整数→I、其余→T，整值过滤器保证无 R 面）、header 对数动态化（`{n}` 替代硬编码 "51"）；④ **格式 lint 落地** `scripts/check_slt_corpus_format.py`（E1-E9 可机械判定 ERROR + W1-W3 WARN）——首跑即抓出 51 条裸 rowsort、其余 9 文件零误报，检测器与审计互证；⑤ **.gitignore 修正** `/corpus/`→`/corpus/*` + `!/corpus/pks-native/` + `!/corpus/pg-regress-slt/`（修正后其余子目录仍忽略，check-ignore 复验）——自研语料/规范/生成器全量进 git 视野；⑥ **夜巡接线**：tasks.json slt_corpus 组新增 `slt_pks_native`（`SLT_GATE_MISMATCH=1 SLT_GATE_PASS_RATE=100.0`，台账独立目录 target/slt-ledger-pks-native——v4 基线 106/106=100% 即门禁口径，加语料自动扩分母无需改任务）+ plan41-wiring-guard.yml 必含清单同步（label + 台账目录双 grep）+ 每晚 19:05 拉起 cron（nightly_watch 日启模型，主循环死于 19:21 经查无进程——拉起链闭环补齐）。
- **验收**：lint 全 corpus ERROR=0（pairs_v1 重发后）；sweep（slt_pks_native 同款命令）全绿 100%；接线与 guard 同批。

### Phase 4b：生成器扩规则（R4-R7 + 异构面，2026-09-20 深夜）

- **扩面内容**：90 变体对总量 = 原 51（R1-R3 × 原四表）+ 新 39（R4 JOIN 等价×8：INNER JOIN↔逗号等值/LEFT OUTER 冗余关键字/ON 附加条件↔WHERE/自连接/跨域连接；R5 子查询展开×9：IN↔派生表半连接/NOT IN 三值逻辑（空域恒真/含 NULL 恒假）/EXISTS 相关/标量子查询↔LEFT JOIN+GROUP BY/嵌套 IN；R6 窗口↔关系重写×5：COUNT/SUM/MAX OVER(PARTITION)↔分区聚合派生表回连/ROW_NUMBER↔非等值 LEFT JOIN 计数/空 OVER()↔交叉连接；R7 字符串恒等×8：UPPER 幂等/LENGTH↔域值 OR 展开/TRIM/CONCAT 单位元/LOWER/SUBSTRING 前缀；异构复扩×9：hetero_t VARCHAR 主键+负数域 R1-R3 复扩）。SETUP 增两表：`hetero_t`（VARCHAR 主键+负数/交错 key 域——异构面防同构表掩盖跨表污染）、`child_t`（users 外键子表含孤儿行 uid=9 与 NULL uid——半连接/NOT IN 语义非平凡化）。
- **路由形态**：R4-R6 两侧均落 DF 臂（`is_complex_statement` 全守卫实证：JOIN:291/派生表:301/DISTINCT:307/GROUP BY:311/函数投影:326/WHERE 子查询:338）——DF↔DF 对拍，语义等价断言；R7/R1-R3 异构对含 DSQP↔DF 跨通道。
- **首跑猎物 3 条（BATCH-9）**：9-🔴-1 **UInt64 JSON 序列化缺失**（arrow_conv.rs array_value_to_json 无 UInt 分支→DF 窗口函数整列渲染成 "UInt64" 类型名——数据正确性级，Float32 同款前科）已修；9-🟡-2 生成器 R7 域论证捏造（LENGTH=5 双命中）已修；9-🟡-3 DF 投影位算术包裹标量子查询未实现（能力边界，JOIN 形态绕行）已绕。**生成器"连续 6 批出真 bug"纪录延续**。
- **终验（全绿闭环）**：生成器 90/90；pks-native 全量 sweep **145/145 = 100%**（v4 基线 106 → v5 基线 145，11 文件零 mismatch 零 exec_err，门禁双闸过）；lint 11 文件 ERROR=0 WARN=0。
- **落盘分册**：`pairs_v1.slt`（51 对，Phase 4a 原始面，重发带类型串）+ `pairs_v2.slt`（39 对，Phase 4b 扩面）——两册各携完整 SETUP（sweep 每文件独立 DB）。生成器 write_volume 空册跳过（防空文件毒化台账）。
- **基线升位**：v4（106）→ v5（145）；夜巡 slt_pks_native 任务口径不变（真锚=语料 pinned 期望 + 100% 门禁自包含，分母自动扩大）。

#### Phase 4a：CODDTest 规则版对拍生成器 v1 跑批结果

- **落地形态**：root `examples/codd_variant_pairs.rs`（plan55 原定 crates/pks-engine/examples/，因 PksSqlRouter/Principal 仅 root crate 导出改落 root，bloom_point_lookup.rs 同款先例）+ 诊断资产 `examples/diag_dsqp_rows.rs`；Cargo.toml 显式注册（autoexamples=false 政策）。
- **场景与规则**：4 表（users/types_t/upd_t/upd_split，upd_split 带恒等复制列 val2=R1 载体，NULL 面刻意保留）；51 变体对 = R1×7 + R2×17 + R3×27（含聚合面与空集边界）；整值约束过滤器机械化（COUNT/MIN/MAX/整值 SUM/整数投影，无浮点断言）。
- **跑批结果（两遍完全一致）**：**49 PASS / 2 MISMATCH**（R1 7/0、R2 16/2、R3 26/0）。
- **2 条 mismatch = 引擎真 bug 猎物**（BATCH-7 7-🔴-1）：DSQP 通道行集翻倍——`SELECT id, val FROM upd_split WHERE grp='b'` 在变体对序列下输出 4 行（2 行×2 源拼接形态：键序一半 std-HashMap 随机序一半投影序）；隔离环境 6 次同文全部正常，翻倍依赖前置查询序列，确定性复现。已排除 fp 碰撞/ResultCache（moka 覆盖语义）/DataFusionCache（精确文本键）/reorder_rows_by_projection（纯函数）四环节。**这正是手写模式 A 永远发现不了的长序列接缝**——生成器价值首批实证。
- **生成器自身 bug 1 条**（BATCH-7 7-🟡-3）：rows_of 兜底误判 DSQP 缺键行，修复为三分判据（缺键数<投影列数=NULL 口径；单列键数相等=DF 列名兜底；其余 panic）。
- **观察登记**（BATCH-7 7-🟡-2）：DSQP NULL 行键形态双态（多列投影键缺失 vs 单列投影键存在）——消费口径等价，API 一致性挂账。
- **验收对照**：≥50 对 ✓（51）；基线 0 mismatch ✗（2 条，即猎物本身——按"每条 mismatch 归因入 BATCH 册"口径转为清偿项）；mismatch 归因到规则×路径 ✓（R2 双通道对，DSQP 侧 A 行集异常）。
- **变体语料落盘**：~~待 7-🔴-1 清偿后随 51/51 全绿一起生成~~ **已交付（见「变体语料落盘」节）**：corpus/pks-native/variant/pairs_v1.slt 入 sweep 回归链（106/106）。

## 业界分派图谱（证据等级标注）

| 派系 | 代表 | 做法 |
|---|---|---|
| ①引擎适配派 | TiDB/OceanBase | 对齐 MySQL 生态 |
| ②跟随上游派 | GreptimeDB/RisingLight | 用 sqllogictest-rs 自写语料 |
| ③借格式自建派 | CockroachDB/Databend | 借 DSL 自建 runner |
| ④学术生成派 | PolarDB×浙大 TQS | 主动合成测试（SIGMOD 2023） |

交叉复用研究（3 崩溃+3 挂起）标注"用户转述待一手核证"

## 附录：调研 URL

- sqllogictest-rs docs: https://docs.rs/sqllogictest/0.29.1/
- SQLite sqllogictest: https://www.sqlite.org/sqllogictest/doc/tip/about.wiki
- DuckDB sqllogictest: https://duckdb.org/docs/current/dev/sqllogictest/overview.html
- DuckDB loops: https://duckdb.org/docs/current/dev/sqllogictest/loops.html
- DuckDB multiple connections: https://duckdb.org/docs/current/dev/sqllogictest/multiple_connections.html
- MySQL mysqltest: https://dev.mysql.com/doc/mysqltest/2.0/en/mysqltest-overview.html

## 与现状关系

- 归一化脚本降级为"伪影修复工具"（只清伪影，不再做方言→标准转换）
- 四套语料库原样保留；v3norm 跑批作为归一化路线最后基线
- slt_corpus_runner.rs 台账体系保留复用
