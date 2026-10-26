# Plan 66 — 自有语料批量生成：四条生成轨道（他库衍生 / CODD 扩面 / DSQP 矩阵 / 场景集）

> 状态：in_progress（2026-10-20 立项；2026-10-21 S1 落地——证据见 §六）
> 背景：我们长期跑别人的语料（pg-regress / MySQL mtr / TiDB / SQLite / pgvector），
> 它们证明的是**兼容性**；我们自己的 DSQP+SQL 混合形态、AI 原生面、钩子体系、
> 事务/多形态语义，外来语料**永远覆盖不到**。自有语料 `corpus/pks-native` 目前
> 仅 12 文件 / 246 块 / 90 对变体（plan55 Phase 4a/4b），量级不足以守产品正确性。
> 本计划建立四条可批量化、**oracle 不自证**的生成轨道，并全部接入既有门禁。
> 与 plan65 关系：plan65 = 吸收外来语料（兼容性）；plan66 = 生成自有语料（正确性/
> 差异化）。互不替代，语料矩阵并列。

## 〇、现状盘点（2026-10-20 实锚）

| 资产 | 位置 | 现状 |
|:--|:--|:--|
| 对拍生成器（R1-R7） | `examples/codd_variant_pairs.rs` | CODDTest 规则版，90 对变体，运行 `cargo run --example codd_variant_pairs --features sql-full --release` |
| 变体语料 | `corpus/pks-native/variant/pairs_v1.slt` / `pairs_v2.slt` | 51 + 39 对，均入库 tracked |
| 基础/场景语料 | `corpus/pks-native/{basis,pax,integration,txn,probe}/` | 10 文件 156 块（PAX 类型/聚合/join_cte/事务/repro） |
| 门禁 | 夜巡 `slt_pks_native` | `SLT_GATE_MISMATCH=1 SLT_GATE_PASS_RATE=100.0`，v5 基线 145/145=100%（分母自动扩） |
| 格式 lint | `scripts/check_slt_corpus_format.py` | E1-E9 ERROR / W1-W3 WARN，契约定序/rowsort/类型串 |
| 语料规范 | `docs/PKS_SLT_CORPUS_SPEC.md` §4.4 / §5.3 | 生成器契约四要素 + 结构化头（id/anchors/retire_when/notes） |
| DSQP 操作面 | `crates/pks-common/src/protocol_types/operation/mod.rs` | **30+ 操作**：Select/Insert/Upsert/Update/Delete/BulkInsert/BulkUpsert/Aggregate/VectorSearch/TextSearch/HybridSearch/Observe/Actuate/Subscribe/Remember/Recall/Forget/Saga/Pipeline/Call/Begin/Commit/Rollback/Savepoint/RollbackToSavepoint/ReleaseSavepoint/DedupCheck/DedupFind/GraphAddEdge/GraphQueryEdge |

**缺口**：①量级（246 块 vs 外来语料 400 万）②覆盖面只在关系 SQL——DSQP 30+ 操作、
向量/全文/混合检索、Agent 记忆（Remember/Recall/Forget）、钩子（RLS/脱敏/审计/
CDC）、AS OF 时间旅行、国密、双方言混用、多形态部署全部零语料。

## 一、核心纪律：oracle 不自证（本计划的生死线）

**禁止**「跑自己引擎 → 把输出存成期望值」——那会把 bug 固化成契约（自证循环）。
合法 oracle 只有三种：

| oracle | 机制 | 适用 |
|:--|:--|:--|
| **变形关系（metamorphic）** | 生成语义等价对 (Q, Q')，两侧结果必须一致；零期望值 | 已有 R1-R7；扩 R8-R11 |
| **双通道差分** | 同一语义强制走两条执行路径（DSQP 快路径 vs DataFusion 兜底），结果必须一致 | 他库语料衍生（A1）；R2 是单点先例 |
| **变换推导** | 对已验证语料施加可证变换（改表名/列序/别名/类型安全字面量），期望值按变换规则同步迁移 | 他库语料衍生（A2） |

任何一条新语料必须能回答「期望值从哪来」——答不上来不入库。

## 二、四条生成轨道

### A. 他库语料衍生（把外来语料转成自有对拍语料）

**A1 双通道差分（主力，预计数千条）**：抽 `corpus/pg-regress-slt` / `mysql-mtr-slt`
中可安全重放的 SELECT（无副作用、无系统表依赖），每条生成两个变体：
- Q_dsqp：保持简单投影形态（router 走 DSQP 快路径）；
- Q_df：加无害别名/表达式强制 DF 兜底（`is_complex_statement` 守卫面）；
- 断言两侧结果多重集一致；路由归属写进结构化头（防仲裁变更后静默换路）。

实现 `scripts/slt_dualpath_gen.py`：输入吸收语料 → 输出
`corpus/pks-native/differential/<family>.slt`（带 provenance 头 + 路由 pin）。
MVP 先 300 对（int/float/text/date 四族），全绿后扩到全量可解析 SELECT。

**A2 变换推导（配套，低风险）**：对已验证期望施加可证变换——表名/列名重命名、
投影列序交换、`WHERE a=1 AND b=2` ↔ `WHERE b=2 AND a=1`、整数列恒等复制列替换。
期望值按变换规则同步（不调用引擎生成期望）。

**A3 方言互译白名单（克制的跨方言）**：只在语义确定交集（整数/VARCHAR/BOOLEAN
基础类型 + 基础 DML + 无排序依赖）生成 PG↔MySQL 双版本，验证同一语义两方言
结果一致。超出白名单不生成（宁缺毋滥）。

### B. CODD 规则扩面（现有生成器加规则）

- **R8 向量距离对**：`ORDER BY vec <-> q LIMIT k` ↔ 手工 L2 计算排序；
  归一化向量下 Cosine ↔ InnerProduct 排序一致；metric 配置（L2/IP/Cosine）互证。
- **R9 JSON 路径对**：`j->>'a'` ↔ `json_extract(j,'$.a')`；`#>` 链式 ↔ 逐层 `->`。
- **R10 时间函数对**：`date_part('year',d)` ↔ `extract(year from d)`；
  `d + interval '1 day'` ↔ `d + 1`（date 域）；`date_trunc` 幂等。
- **R11 窗口帧等价**：`ROWS BETWEEN 2 PRECEDING AND CURRENT ROW` ↔ 手工累计子查询。
输出 `pairs_v3.slt`+；规则论证逐条写 note（沿用 R7 域论证纪律，防"域论证捏造"）。

### C. DSQP 原生操作矩阵（外来语料零覆盖，价值最高）

新 `examples/dsqp_op_matrix.rs`：对 30+ `DsqpOperation` 按 **操作 × 事务上下文 ×
载荷形态** 生成矩阵，断言的是**协议不变量**而非期望值：

| 不变量 | 覆盖 |
|:--|:--|
| 读己写 | Begin → Insert → Select（同事务可见）→ Rollback → Select（不可见） |
| 回滚清空 | Delete/Update 后 Rollback，全表恢复原状 |
| 提交持久 | Commit 后重开连接可见（嵌入式 reopen） |
| 幂等/重放 | Upsert 重复键、DedupCheck/DedupFind |
| 保存点 | Savepoint → 写 → RollbackToSavepoint → 保留早期写、撤销晚于保存点的写 |
| 错误码稳定 | 非法载荷 × 每操作 → 固定错误码（fail-closed） |
| 向量/文本/混合 | VectorSearch/TextSearch/HybridSearch 结果的包含/排序关系 |
| Agent 记忆 | Remember → Recall 命中 → Forget 后不可见（作用域隔离） |
| 图操作 | GraphAddEdge → GraphQueryEdge 往返 |
| Saga/Pipeline | 多步失败 → 补偿/中止（按状态机不变量） |

生成的是 Rust 驱动脚本（非 SLT；DSQP 载荷不是 SQL 文本），结果落
`corpus/pks-native/dsqp/` 的 SLT 摘要（每条不变量一个 query 块：`SELECT 1` 语义
断言由驱动在断言失败时输出失败标记）——或直接作为 `cargo test` 集成测试。
**选型**：先做 `cargo test --test dsqp_op_matrix`（断言即契约，CI 可跑），
再把关键不变量转 SLT 摘要供夜巡。

### D. 场景集（手写 + 排列填充，产品差异化）

每条场景 = 手写骨架（人工核验期望）+ 生成器补排列（参数域组合）：

1. **向量+SQL 混合**：KNN + 标量过滤 + JOIN + 聚合，验证"内置向量不是外挂"；
2. **AS OF 时间旅行**：基线 + 多次写 → 各代快照读取一致性（旧值不可变）；
3. **钩子体系**：RLS（跨主体不可见）、脱敏（MaskingHook 输出）、审计（AuditValueHook
   Old/New）、CDC（变更流）——同一写入在四个钩子面的可观测性；
4. **国密**：SM2 签名/SM3 链/SM4 加密列 往返 + 篡改检测；
5. **双方言混用**：同一会话 PG 语法 + MySQL 语法交替，catalog 一致；
6. **多形态**：嵌入式 vs HTTP 同一 SQL 结果一致（双入口对拍）。

## 三、基础设施与门禁

- **目录**：`corpus/pks-native/{differential,variant,dsqp,scenario}/`（`.gitignore`
  已有 `!/corpus/pks-native/` 例外，自动入库）。
- **provenance 头**（spec §5.3）：每文件/每块带 `id` / `anchors`（F-xx/SL-xx）/
  `retire_when`（重构/行为变更时退休条件）/ `notes`（oracle 类型与论证）。
- **lint**：`check_slt_corpus_format.py` ERROR=0 为入库门。
- **门禁**：夜巡 `slt_pks_native` 100% 口径不变（分母自动扩）；新增
  `slt_pks_native_diff` 任务（同 gate）；DSQP 矩阵作为 `cargo test` 入 CI。
- **运行预算**：单文件 < 5s；差分全量 < 2min；超预算降采样（seed 固定可复现）。
- **失败的处置**：任一 mismatch/断言失败 = **发现 bug**，入 BATCH 册归因
  （规则编号 + 路由路径），修产品不修语料（铁律：源码问题修源码）。

## 四、实施切片

| 切片 | 内容 | 验收 |
|:--|:--|:--|
| **S1** | A1 双通道差分 MVP：`scripts/slt_dualpath_gen.py` + 4 族 300 对 | ✅ 2026-10-21（证据见 §六：600/600=100%、pin 300/300、lint 0/0；首跑发现入 BATCH-104） |
| **S2** | B 规则扩面 R8-R10：向量/JSON/时间 变体对 pairs_v3 | ✅ 2026-10-21（证据见 §六：pairs_v3 25/25、全量 777/777、lint 0/0；探测发现入 BATCH-110） |
| **S3** | C DSQP 矩阵：读己写/回滚/保存点/错误码/记忆/图 六组不变量 | ✅ 2026-10-21（`tests/dsqp_op_matrix.rs` 30 全绿；发现入 BATCH-112：BulkUpsert 数组漏写已修） |
| **S4** | A2 变换推导 + A3 方言白名单 | ✅ 2026-10-21（pairs_v4 17 query 全绿；探测发现入 BATCH-114：MySQL LIMIT 逗号分页静默全表返回已修） |
| **S5** | D 场景集（混合/时间旅行/钩子/国密/双方言/多形态） | ✅ 2026-10-21（证据见 §六：4 驱动测试 7/7 全绿 + 4 场景 SLT 入库 `corpus/pks-native/scenario/`；route.rs KNN + runner dual_dialect 修复；夜巡 @all 递归覆盖） |
| **S6** | 文档收口：spec §4.4 更新生成器清单；plan65 §七 互引 | ✅ 2026-10-22（spec §4.4 D 项落地 + §5 目录补 `scenario/`；plan65 §七 互引强化；doc-link 绿） |
| **S7** | 八项留白收口（本轮 2026-10-22）：A1 bool 族扩面 / A2 机械化生成器 / A3 白名单扩面 / R11 窗口帧 / S3b 搜索包含排序 / DSQP 摘要进夜巡 / join_autoinfer 完整不变量集 / route.rs KNN 归属登记 | ✅ 2026-10-22（证据见 §六 S7；发现入 BATCH-117：Utf8View/Int32 渲染 + `$eq` 静默空集均已修） |
| **S8** | 生成扩面 + 夜巡自动再生成（本轮 2026-10-22）：A2 规则 T7-T13 扩面 / `pks_native_corpus_regen` 夜巡任务（每夜自动再生成 + 三门执行）/ A3 扩面第二批（route.rs KNN 仍让位同事 WIP） | ✅ 2026-10-22（证据见 §六 S8） |
| **S9** | 生成扩面第二批（2026-10-22/23）：FilterOp 字符串范围变体（StrGt/StrGte/StrLt/StrLte/StrBetween）+ date 族范围类谓词恢复（BATCH-104 §一 retire_when 兑现）+ translator 同字段标量×对象 AND 合并 / 互斥标量 `$and` 兜底（BATCH-119） | ✅ 2026-10-22（证据见 §六 S9） |
| **S10** | 生成扩面第三批（2026-10-23）：text 族范围类恢复（ASCII 守卫 + 字节序 oracle）+ decimal/timestamp 两新族（456→七族差分）+ Ne 谓词 NULL fail-open 双链修复（BATCH-123 §一）/ bitcask DECIMAL 写读错位挂账（§二，同事域） | ✅ 2026-10-23（证据见 §六 S10） |

## 五、风险与边界

1. **自证循环**（最高风险）：只用变形/差分/变换三种 oracle；review 时逐条追问
   "期望值从哪来"。违反者退回。
2. **路由漂移**：差分对依赖路由归属（DSQP/DF），仲裁逻辑一变语料就假红——路由
   形态写进结构化头并 pin；`is_complex_statement` 变更时同步复查。
3. **浮点渲染漂移**：沿用整值过滤器（COUNT/MIN/MAX/整值 SUM/整数列投影），非整值
   断言必须给出精确值论证（spec §1.4 例外三）。
4. **生成器是代码也会坏**：生成器自身入 review + 自带单测（规则函数级）；生成
   语料与生成器同批提交（可复现）。
5. **运行成本**：DSQP 矩阵与全量差分不进 PR 门（夜巡/手动跑），避免拖慢日常。
   （S7 实况修正 2026-10-22：`default` feature 含 distributed/crypto-gm/
   datafusion-integration，ci.yml `cargo test --all-targets` 实际已把
   dsqp_op_matrix / join_autoinfer / dualpath_route_pin / scenario_* 等驱动
   拉进每次 push/PR 的 CI——无专属 job，靠 all-targets 覆盖，与"不进 PR 门"
   的原表述相反；本条按实现实况登记，运行成本实测可接受（矩阵 ~5s）。）
6. **边界**：不替代外来语料（兼容性由 plan63/65 负责）；不与另一窗口的
   rowsort/pg_input_*/ctid 施工面交叉——`tests/slt_corpus_runner.rs` 若需扩展
   （如 DSQP 摘要格式）错峰合入。

## 六、执行日志

### S1 · A1 双通道差分 MVP（2026-10-21 落地）

**产物**：
- `scripts/slt_dualpath_gen.py`：源语料行域提取（仅 `statement ok` INSERT）+
  谓词三值逻辑求值 + 双形态发出（A=裸投影 DSQP / B=CTE·派生表·DISTINCT·表达式
  别名 DF）+ 规则函数级单测（`--selftest`，生成前自动跑）+ 自检不过拒绝落盘
  （spec §4.4 要素 1）。
- `corpus/pks-native/differential/`：`diff_int.slt` / `diff_text.slt` /
  `diff_date.slt` / `diff_float.slt`，四族各 75 对，共 **300 对 / 600 query**
  （每文件自包含建表+插数——pks-native 每文件独立库）。
- `tests/dualpath_route_pin_tests.rs`：双层 pin——A 记录 `!is_complex_statement`
  且 `translate_statement_to_dsqp` 接受（防 translator 静默拒绝→DF 回退的假绿）；
  B 记录命中 complexity 守卫。
- `benches/tasks.json`：新增夜巡 `slt_pks_native_diff`（同 MISMATCH=1 +
  PASS_RATE=100.0，独立台账 `target/slt-ledger-pks-native-diff`）；
  `slt_pks_native` 的 `@all` 已递归含 differential/（分母自动扩，100% 口径不变）。

**oracle 口径**：行数据 = 源语料 PG upstream 保真行（每表另构造 1 行 NULL）；
期望值 = 谓词在行域上的三值逻辑求值（变换推导），**不跑引擎取输出**；两侧记录
共享同一期望块——双通道必须同时命中外部真值，任一侧漂移即 red。浮点仅二元
精确值（k/2^m，spec §1.4 例外三），非精确值只允许进入空集/仅 0.0 命中的谓词
（生成侧机械化守卫）。

**验证**（2026-10-21，本机；BATCH-104 修复收口后复验）：
- 差分 sweep：600/600 = **100%**（0 mismatch / 0 exec_err；22/22 statement ok）。
- 全量 `slt_pks_native`（@all，含 differential）：16 文件 **752/752 = 100%**。
- 路由 pin：300/300 对通过（`tests/dualpath_route_pin_tests.rs` 动态解析记录）。
- 格式 lint：16 文件 ERROR 0 / WARN 0；生成确定性（两次生成逐字节一致）。
- 生成器单测：`--selftest` 9 组断言（三值逻辑/二元精确守卫/LIKE 转义/投影列数/
  有限性守卫/date 谓词类纪律 + 流长门）。

**首跑发现（BATCH-104，四组）**：① date 列 WHERE 等值谓词双路径返回 0 行
（投影上下文正常；IN/OR/NOT IN/退化 BETWEEN 同受影响）；② 无效历法日期
'1997-02-29' 存储后 COUNT 可见/过滤不可见；③ float4 溢出字面量 '10e70' 静默
存为 0.0；④ float4 科学计数渲染错位（双通道同错，差分盲区）。受影响行域/
谓词类已在生成器显式裁剪（retire_when 指向 BATCH-104），非降门禁。

**收口（2026-10-21 08:0x）**：① 已修（三处：SELECT 表名折叠对齐 + 降级目标
永假 + **DF Date32 值槽回写 ISO**），date 等值类全量恢复——差分 date 族
75 对（150 query）全绿，无需降目标。③④ 已修/已裁剪。仅剩 date/text **范围类**
暂裁（FilterOp f64 单态无字符串字典序承载，BATCH-104 §一 retire_when）。

**偏差与边界**（诚实登记）：
- float 族源表（FLOAT4/FLOAT8）仅 0.0 可断言（其余值非二元精确），体量由构造的
  DIFF_DYADIC8/4 表补齐——数据为构造，oracle 仍为行域求值，属 A1 派生面。
- date 族**范围类谓词暂裁**（BATCH-104 §一，FilterOp 字符串范围承载缺口）；
  等值类已恢复并扩面：源表 DATE_TBL + 构造 DIFF_DATE_BOUNDARY（负日序/纪元
  零点/闰世纪/重复值/远期，重复日期验证多行命中）。
- 生成器与语料同批提交；扩面（全量可解析 SELECT / 更多族）按 §四 S2+ 推进。

### S2 · B 规则扩面 R8-R10（2026-10-21 落地）

**产物**：`corpus/pks-native/variant/pairs_v3.slt`——手写 + 变换推导期望
（**不跑引擎取输出**；header/每组规则 note 记域论证）：
- **R8 向量距离对**（8 query）：L2 勾股 3-4-5 / 对称性 / 自距离 0；Cosine
  正交 1、同向 0、反向 2；InnerProduct 11。全部取可精确表达值，规避 15 位
  有效数字渲染的舍入推断。
- **R9 JSON 路径对**（8 query）：`->>` ↔ `json_extract($.a)`、`#>> '{a,b}'` ↔
  `json_extract($.a.b)`、链式 `-> ->>` ↔ `$.a[1]`、JSON null → SQL NULL、
  `#>>` ↔ `jsonb_extract_path_text`（布尔互证）。
- **R10 时间函数对**（9 query）：`extract` ↔ `date_part`、月/日字段、闰日
  推进（`+ interval` ↔ `+ 1`）、日期差、`date_trunc` 幂等、epoch 秒。

**探测发现（BATCH-110，两条均修）**：① `json_extract` 对象路径 `$.a` 静默
NULL（BATCH-66 只实现 `$[N]`；通用路径导航补齐，数组写面未动）；② 格式门
E8 对 SQL 字面量误报（JSON 成员冒号 / `::cast` 第二冒号；剥字面量 + 收紧
正则，10 组真假阳性矩阵验证）。JSON 通配路径（`$.a[*]`）仍不支持（fail-NULL，
MySQL 语料唯一非数组形态，行为未漂移）。

**验证**（2026-10-21，本机）：
- `pairs_v3`：25/25 = **100%**（首跑）。
- 全量 `pks_native @all`（含 differential + variant）：17 文件 **777/777 = 100%**。
- 格式 lint：17 文件 ERROR 0 / WARN 0。
- 单测：`json_extract_path_forms`（9 断言）；`json_path_get` 12 组路径矩阵
  在隔离 crate 验证（撞车窗口临时件）。

**边界**：R11 窗口帧等价未入本轮（plan66 S2 定义为 R8-R10）；R8 用表达式
面（`::vector` cast + 距离算子/函数），不涉向量列存储与 ANN 索引面（后者
归 S3 向量操作矩阵）。

### S3 · C DSQP 操作矩阵（2026-10-21 落地）

**产物**：`tests/dsqp_op_matrix.rs`——26 条协议不变量（+4 builder 测试）覆盖
30+ 操作：A 事务（读己写/回滚清空/提交可见/保存点层级/RELEASE/无事务
fail-closed）、B 幂等（Upsert 同键重放、BulkInsert/BulkUpsert 数组、
DedupCheck 判重指向、DedupFind 空索引）、C 记忆（Remember 校验/Recall 命中/
Forget 按内容/缺载荷）、D 图（边往返/出入度方向/TopNodes/非法载荷）、
E 搜索（空向量/空查询稳定、Hybrid 双缺 fail-closed）、F Saga/Pipeline
（全成功/失败补偿/Pipeline 串行）、G 错误类别稳定（同输入两次同 variant）。

**矩阵契约实证（新钉住）**：事务内**写与 Select 都必须携带 transaction_id**
——写不带即自动提交（Rollback 无效）、Select 不带不合并工作集（读己写不可
见）。此前无集成测试钉住该契约。

**发现（BATCH-112，两条均修）**：① BulkUpsert 数组只处理首元素（data_map
取 first）→ 第 2..N 元素静默漏写；入口逐元素递归修复，矩阵 b2 钉住。
② `protocol_operation_tests` 手工 pin 变体数 75（实际 79）且手写清单缺
PaxQuery/Savepoint/RollbackToSavepoint/ReleaseSavepoint——两断言长期红；
改为 `all_operation_names().len() == ALL.len()` 互拍 + 清单补齐。

**验证**（2026-10-21，本机）：矩阵 30/30；`bulk_operation_boundary_tests`
8/8；`protocol_operation_tests` 78/78。

**边界**：向量/文本/混合检索的包含/排序关系需向量列 fixture（S3b）；
DSQP 矩阵暂为 `cargo test` 面，未转 SLT 摘要进夜巡（plan §二 C 的第二半）。

### S4 · A2 变换推导 + A3 方言白名单（2026-10-21 落地）

**产物**：`corpus/pks-native/variant/pairs_v4.slt`（A2 10 + A3 7 = 17 query，
手写 + 变换推导期望，不跑引擎取输出）：
- **A2 变换推导**：投影列序交换、AND 交换律、比较镜像（字面量在左）、
  字面量等值镜像、德摩根（**受限域**——`IS NOT NULL` 门内；三值逻辑下
  NULL 行使两式不等价，探针实测定域后生成）。
- **A3 方言白名单**（首轮语义确定交集）：反引号标识符 ↔ 裸标识符、
  MySQL `LIMIT o,c` ↔ `LIMIT c OFFSET o`、IFNULL ↔ COALESCE、双引号 ↔
  单引号字符串。

**流程纪律（plan §二 A3 的实证）**：白名单逐项**探测先行**、再进语料——
首轮探测（五轮探针）即抓出 MySQL 逗号分页缺陷（BATCH-114）：Generic/PG
方言解析静默丢整个 limit 子句 → **全表返回**（`LIMIT 2,2` 返回 5/5 行）；
mysql-mtr 语料 12 处逗号 LIMIT 被转换器登记 `statement ok`（无期望值）
掩盖。修复三层挂接：`rewrite_mysql_limit_comma` 文本归一（parse 前，AST
层无从改起）+ router `execute` 入口 + session 改写链两处。回归：单测
10 断言 + e2e 7 断言（LIMIT 0 恒空集口径同步钉住）+ mysql-mtr 全量
1210 文件 sweep 复验（86.91% statement ok，逗号 LIMIT 相关 0 错）。

**验证**（2026-10-21，本机）：pairs_v4 17/17；全量 `pks_native @all`
18 文件 **794/794 = 100%**；lint 0/0；`cargo check --lib` 绿；矩阵回归绿。

**边界**：A3 扩面（CAST/CONCAT/日期字面量互译）待后续探测轮；S4 未含
A2 全量 SELECT 变换生成器化（当前手写对，机械化生成按 §四 S6 收口评估）。

### S5 · D 场景集（混合 / 时间旅行 / 钩子 / 国密 / 双方言 / 多形态）（2026-10-21 落地）

**产物**：`corpus/pks-native/scenario/` 4 条语料 + `tests/scenario_*_tests.rs` 4 个驱动测试（7 用例），六场景全覆盖：
- **① 向量+SQL 混合**（`vector_hybrid.slt` + `scenario_multiform_parity_tests.rs`）：嵌入式 `PksSqlRouter::execute_rows` 与 HTTP `handle_sql_post` 双入口 canon 规范化多重集对拍（聚合锚点 COUNT=5 / SUM=340 一致）。
- **② AS OF 时间旅行**（`asof_time_travel.slt` + `scenario_time_travel_tests.rs`）：`SNAPSHOT TABLE` 代际 + `TIMESTAMP AS OF <wm>`，旧代不可变、早于首代 fail-closed。
- **③ 钩子体系矩阵**（`rls_policy_sql.slt` + `scenario_hook_matrix_tests.rs`）：同一写经 RLS/Masking/Audit/CDC 四面可观测——alice（owner=alice）放行、bob 跨主体拒绝；old.title / new 载荷（values 通道 col_N 键）；1 条 Update CDC 事件；title="***" 脱敏。
- **④ 国密 SM2/SM3/SM4**（`scenario_crypto_gm_tests.rs`）：手工推导 oracle（SM3 GB 标准向量 / SM2 往返篡改 / SM3 审计链 / SM4-GCM 往返篡改），不跑引擎取输出。
- **⑤ 双方言混用**（`dual_dialect.slt` + multiform 驱动测试）：双方言 SQL 面可切换，SLT 通道正确路由。
- **⑥ 多形态嵌入式 vs HTTP**（multiform 驱动测试）：双入口 canon 对拍。

**流程纪律**：期望值全部为手工推导 / 密码学标准向量 / 双通道差分，未采用"跑引擎取输出存期望"。驱动测试直驱真实件（`PksDbBuilder::memory` + 统一 HookRegistry）；RLS 用 `FixedOwnerResolver` 隔离存储噪声（生产 `StorageRowOwnerResolver` 走 `owner_of_row` 抽取，非 `.get("_pks_owner")`）。场景主体以超管注入——仅绕过表级 `authz`/`ownership` 闸门，**行级 RLS 仍按 `principal.id` 与行 owner 比对**（契合 RlsHook"表级通过后到行级"语义）。

**修复联动**：`crates/pks-datafusion/src/router/route.rs`（BATCH-116 KNN 路由——HNSW 结果经 SQL 侧重排，双入口一致）；`tests/slt_corpus_runner.rs`（dual_dialect 方言白名单修复）。

**验证**（2026-10-21，本机，`--features datafusion-integration,distributed,crypto-gm`）：4 驱动测试 **7/7 全绿**；4 场景 SLT 入库 `corpus/pks-native/scenario/`（夜巡 `pks_native @all` 经 `collect_tests` 递归覆盖子目录，护栏 `SLT_EXPECT_FILES` 未设故不误报）；`cargo check --lib` 绿。提交：`f6cf47f`（路径隔离 plumbing，10 文件，不夹带工作树其他改动）。

**边界**：route.rs KNN 扩面（更多向量算子双入口一致性）待后续。

### S6 · 文档收口（2026-10-22 落地）

闭环 plan66 全部切片的文档一致性——三处更新：

1. **spec §4.4 生成器清单**：D 场景集项由规划态标记为 ✅ 落地，补 4 驱动测试 + 4 场景
   语料路径与 oracle 纪律（无引擎自存期望）；
2. **spec §5 目录组织**：`corpus/pks-native/` 补 `scenario/` 子目录（S5 手写场景语料，
   与 `variant/` 生成器隔离）；
3. **plan65 §七 互引**：强化"配套 plan66"段落，补"截至 2026-10-21 plan66 S1–S5 全落地"
   对齐说明，与 plan65 S1–S4 外来语料爆破形成互补闭环。

plan66 与 plan65 的双向互引现完整（plan66 顶部关系说明 + 本条；plan65 §七 互引段）。

### S1 期间发现：DSQP 自动 JOIN（图路径）无跨路径覆盖（S3 扩面项）

`docs/dsqp.md`（§3.2/§3.3/§5.7/术语表）把"自动 JOIN"列为 DSQP 原生核心能力：
点号 `select`/`filters` → `parse_select` 拆多表 `fields`
（`crates/pks-mcp/src/server/tools_translate.rs`）→ 执行器 `detect_join_tables`
（`crates/pks-executor/src/utils.rs:105`）→ `RelationGraph` BFS 多跳寻路
（`crates/pks-common/src/entity/graph.rs:366`）→ Hash/FFX/列式 JOIN
（`crates/pks-executor/src/join/mod.rs`；`join_type=left`、`via` 消歧、多跳、
join 上聚合、compound OR）。SQL `JOIN` 语法被 translator 明确拒绝交 DataFusion
（`pks-sql-compat/src/lib.rs` 测试），即**同一语义两套独立实现**；而自动 JOIN 侧
仅 unit/e2e 覆盖（`join_e2e_cov_tests`、`graph_via_bug_verification_tests`），
无语料/夜巡规模对拍。

S3 扩面时增加 `join_autoinfer` 不变量组（A=DSQP 点号面，B=SQL JOIN(DF) +
构造数据推导期望——差分+变换双 oracle；SLT 触达不到：关系注册无 SQL DDL，
driver 形态同 `dsqp_op_matrix`）：
- 点号解析/裸字段推断（D7）/同名歧义全返回/object vs relation 判别（D6）；
- smart error 契约：`FIELD_NOT_FOUND` + `suggestion.corrected_query` + `join_path`；
- 一对多行膨胀（不去重）、LEFT、多跳、`via` 消歧、target filters、join 上聚合、
  compound OR、无关联路径显式报错、`AccessLevel`（auto/explicit/private）。
- 首轮驱动（`tests/join_autoinfer_dualpath_tests.rs`）已落地 8 组：INNER 单跳 /
  主表过滤 / 目标过滤（多表格式）/ LEFT 孤儿行 + NULL / 多跳 / 无路径报错 /
  点号 filters（文档 §3.3）/ 点号过滤单独触发 JOIN——A=DSQP 图 JOIN 与 B=SQL
  JOIN(DF) 双侧均与构造期望一致。
- **BATCH-106 已修**（2026-10-21）：点号 filters 在执行器
  `extract_table_filters` 入口归一回多表格式（D6 嵌套 JSON 路径例外），
  `detect_join_tables` 识别点号前缀（过滤-only 也触发 JOIN）。验证：
  executor utils 单测 8/8、join 驱动 8/8、executor_utils 集成 21/21、
  `cargo check --lib` 0 error；同时修正 `executor_utils_tests` 中与
  2026-10-03 逻辑键保留语义冲突的过期断言。

### S7 · 八项留白收口（2026-10-22 落地）

用户拍板："把没做的一起都做了不留活茬"。八项逐一收口，发现入 BATCH-117
（两处源码修复：DF 渲染缺 Utf8View/Int32 分支、filter `$eq` 显式算子
静默空集；一处同事半成品 E0502 最小修复）。逐项：

1. **A1 差分扩面——bool 族**（`scripts/slt_dualpath_gen.py` v2）：
   - 源 = `corpus/pg-regress-slt-norm/boolean.slt` BOOLTBL1/2（PG upstream
     保真行）；非布尔字面量 `bool 'XXX'` 行剔除（upstream 静默失败，PG
     expected 实际 4 行 f）；BOOLTBL1 的 CREATE 被源多行语句块吸走（块首
     无分号）——DDL 走 fallback 手写单行，不改通用扫描器。
   - 谓词流 30 条形态类（等值/不等/IS 族含 IS UNKNOWN/IN 族/复合/矛盾
     恒空集/三值面）——bool 语义域仅 {TRUE,FALSE,NULL}，30 已穷尽，不注水
     凑 75：`family_targets` 按族可配（bool=30）。
   - 渲染口径 1/0（runner SQLite 布尔语义）；字面量统一 TRUE/FALSE。
   - 产物 `differential/diff_bool.slt` 30 对；**差分五族 sweep 660/660=100%**
     （0 mismatch / 0 exec_err）；其余四族逐字节不变（生成确定性保持）。
     `slt_pks_native_diff` 任务注释同步（330 对口径）。
2. **A2 机械化生成器**（`scripts/slt_transform_gen.py`，v1）：T1 表/列重命名 /
   T2 投影列序交换（期望块逐行换列序）/ T3 AND 交换律 / T4 比较镜像 /
   T5 字面量等值镜像 / T6 整数恒等复制列替换（id+0）；期望 = 变换规则在
   构造行域直接求值（8 行含双 NULL 行），selftest 拒绝坏规则落盘（首跑
   抓到 Python None 比较三值坑）。产物 `variant/pairs_v5_a2.slt` 12 query
   全绿；lint 0E/0W。
3. **A3 白名单扩面**（探测先行，探针件 `tests/probe_r11_dialect.rs` 留档）：
   CAST(x AS VARCHAR) ↔ x::TEXT、CAST 文本→整数、MySQL CAST AS CHAR、
   CONCAT 函数 ↔ PG `||`、DATE 关键字 ↔ CAST 字符串、EXTRACT 互译——
   实证后入库 `variant/pairs_v6_a3.slt` 11 query 全绿。**探针抓出真缺陷**
   （BATCH-117 §一）：CAST/EXTRACT 整列渲染类型名（"Utf8View"/"Int32"）
   ——to_json.rs 补四分支后值正确；CONCAT NULL=MySQL 口径（空串）/PG `||`
   传染，两侧不互译实锚入库。
4. **R11 窗口帧等价**（S2 边界遗留）：探针实证窗口函数面全绿（ROWS 滑动帧/
   分区累计/row_number/lag 值全对手工推导）；**对照面**（手工累计子查询）
   不可达——ScalarSubquery 物理计划不支持（BATCH-66 已登记引擎缺口，237
   条），按可断言形态入库 `variant/pairs_v5_r11.slt` 4 query 全绿，
   retire_when 指向 BATCH-66 清偿。
5. **S3b 搜索包含/排序关系**（`tests/dsqp_op_matrix.rs` 新增 H 组 6 用例，
   全套 36/36）：真向量/文本 fixture（Cosine 语义手工推导——store 默认
   Cosine，零向量归一化除零不可用；轴对齐余弦 0/0.4/2/3/1 可精确比较）。
   H1 top-1 最近邻 / H2 k 单调包含（top-1∈top-2∈top-4 + 精确成员序）/
   H3 分数降序契约 / H4 文本命中⊇含词集（A46 查询扩展捎带实锚——冷索引
   首查恰等 + 热索引包含方向）/ H5 未含词空集 / H6 Hybrid 融合 id ⊆ 真实
   文档集。坑：TestDbBuilder TEST_LOCK 不可重入（二次 build 死锁，H4 首跑
   挂死实锚，改同实例首查）。
6. **DSQP 矩阵转 SLT 摘要进夜巡**（§二 C 第二半）：SLT 哨兵
   `corpus/pks-native/dsqp/matrix_summary.slt`（A–H 八组 SELECT 1 哨兵，
   夜巡 @all 递归可见）+ `benches/tasks.json` 新任务 `dsqp_op_matrix_nightly`
   （真断言面，全 feature 门同文件 cfg）。
7. **route.rs KNN 算子扩面——归属登记不入工**：实锤为同事活跃 WIP
   （`docs/design/sql-vector-knn-routing-2026.md` 2026-10-22 未跟踪设计文档
   + `knn_bridge_probe_tests.rs` 未提交改动 + 正在跑的探针测试进程；P2/P3
   分期覆盖 Bind 参数/EXPLAIN/更多算子）——按"不重复造轮子"纪律让位，
   本轮不碰 route.rs。
8. **join_autoinfer 完整不变量集**（`tests/join_autoinfer_dualpath_tests.rs`
   +5 组，全套 15/15）：via 消歧（同源双边 orders→users buyer/auditor，
   via 指定 audited_by 选边 vs SQL JOIN ON 对拍）/ 同名歧义（主表裸名 vs
   目标表前缀限定不窜值）/ compound OR（$or 复合析取 vs SQL OR——**抓出
   `$eq` 显式算子静默空集缺陷**，BATCH-117 §二已修：object_ops 映射批缺
   $eq 项，单元+集成双回归锚）/ join 上聚合（Aggregate+多表 fields 走
   A60 execute_aggregate_joined_route vs SQL GROUP BY 对拍，alice 2 单
   350/bob 1 单 50）/ smart-error 契约（dry_run FIELD_NOT_FOUND + relation
   path 建议；裸执行 = SQL 语义空集——A-82-5 文档化选择，两态同钉）。
   **AccessLevel 无行为可断言**（诚实登记）：RelationGraph/RelationEdge
   不消费 access 字段（find_path 寻路不看），serde 往返由 relation.rs 单测
   覆盖；未来 access 参与寻路时补行为断言。

**验证**（2026-10-22，本机）：
- 差分 sweep（五族含 bool）：660/660 = 100%；S7 新语料三件（pairs_v5_a2/
  pairs_v5_r11/pairs_v6_a3）27/27 = 100%；
- `dsqp_op_matrix` 36/36；`join_autoinfer_dualpath_tests` 15/15；
  `pks-common --lib` 826/826（$eq 修复无回归）；
- 语料格式 lint：pks-native 全树（含 3 新文件 + dsqp/ 新目录）ERROR 0；
- 生成器自检：slt_dualpath_gen --selftest + slt_transform_gen --selftest OK。

### S7 补遗 · vector_hybrid 3 红根因收口（2026-10-22 第二轮）

S7 收口时全量 sweep 911 query 中 vector_hybrid.slt 3 条红（NULL 向量距离
0.0 / 距离谓词 NULL 行误命中 / 聚合污染），当时按"route.rs 同事施工面临时红"
挂账——**误归因**。第二轮探针（`tests/probe_null_vec_dist.rs`）实锤：
红的三条全走 DF l2_distance UDF 路径（干净文件 `vector_sql_functions.rs`），
NULL 行的 FixedSizeList 子数组不继承父 null 位 → values 0 填充读成
[0,0,0] → 自距离 0.0；同事的 KNN 桥接（ORDER BY+LIMIT）反而正确排除
NULL 行。修复三处（父级 null 判定/裸 Null 分支/to_vector NULL 传播）+
单元回归锚 `columnar_null_row_propagates`，详见 `docs/audit/BATCH-117.md`
§五。**载体注记**：本节源码修复不在 master 工作树——`vector_sql_functions.rs`
改动随同事 KNN 快路径收进分支 `knn-fastpath-20261022`（`723f8cc95`）；该分支
合入前 `vector_hybrid.slt` 三条 query 在 master 维持红，探针
`tests/probe_null_vec_dist.rs` 同因暂不入库（断言修复后行为，master 必红）。
验证：vector_hybrid 13/13、pks-native 全量 **911/911=100%**、
pks-sql-compat 107/107、pgvector halfvec+cast 面修复前后逐条一致（零扰动）。

### S8 · 生成扩面 + 夜巡自动再生成（2026-10-22 落地）

用户拍板："要每天晚上自动生成几批每天都要跑。"三件事：

1. **A2 生成器扩规则 T7-T13**（`scripts/slt_transform_gen.py` v2）：BETWEEN
   闭区间展开 / IN↔OR 析取链 / 乘法单位元 val*1 / COALESCE↔CASE 回填 /
   DISTINCT↔GROUP BY / MIN↔ORDER BY+LIMIT 1 / NULLIF↔CASE 判空计数。
   selftest 补域计数断言（T7=4/T8=3/T10 回填序/T12=10/T13=4）。
   产物 `variant/pairs_v5_a2.slt` 12→**26 query 全绿**（mismatch 0）。
2. **夜巡自动再生成**：`benches/tasks.json` 新任务 `pks_native_corpus_regen`
   （slt_corpus 组内、门禁 sweep 前）——每夜重跑两个生成器落盘，产物随即由
   同组 `slt_pks_native @all` / `slt_pks_native_diff` / `slt_corpus_format_gate`
   三门执行校验；生成器规则自检不过或对数漂移即拒绝落盘（exit 1/2 阻断）。
   端到端验证：夜巡命令路径再生成 ×2，六产物逐字节一致（确定性保持）。
3. **A3 扩面第二批 / route.rs KNN**：仍让位同事活跃 WIP（knn-fastpath
   分支 + route.rs 未提交改面），本轮不碰；A3 第二批（日期字面量扩展域）
   探测到 CAST/EXTRACT 之外无新增可互译形态（CONCAT NULL 语义两侧分叉
   已实锚 BATCH-117 §四），宁缺毋滥挂账。

**验证**（2026-10-22，本机，预编译 runner 直跑绕同事 cargo 锁）：
- `pairs_v5_a2`（T7-T13 新 26 query）：26/26 = 100%；
- 分目录 sweep（同事占内存触发全量 @all 内存熔断，改小批）：differential
  660/660、variant 173/173、dsqp 8/8、pax 36/36、integration 10/10、txn 2/2、
  probe 7/7、basis 7/7 全 100%；scenario 19/22（3 红为 S7 补遗载体在
  knn-fastpath 分支的已知态，非回归）；
- 语料 lint：pairs_v5_a2 0E/0W；tasks.json JSON 合法性校验过；
- 生成器 selftest ×2 OK（13 规则/26 query）。

### S9 · 生成扩面第二批：date 范围类恢复 + translator 同字段 AND 合并（2026-10-22/23 落地）

**动机**（活茬清单）：BATCH-104 §一挂账的 DSQP 字符串范围承载缺口
（retire_when：FilterOp 增字符串范围变体）是 date 族范围类谓词整族暂裁
的唯一根因。S9 直接兑现该 retire_when，把暂裁面恢复入语料；连带由路由
pin 抓出 translator 同字段 AND 冲突拒译缺陷（BATCH-119 §二）。

**源码**：
- `pks-common` FilterOp 新增 `StrGt/StrGte/StrLt/StrLte/StrBetween` 五变体
  （字典序语义，独立于既有 f64 变体——SIMD/GPU 数值 kernel 零扰动）；
- parser：`parse_numeric_op` 对非数字字符串字面量产 Str*（此前降级
  Between(NaN,NaN) 永假）；`parse_between_op` 双字符串界产 StrBetween；
  `numeric_to_between` 支持 $gte+$lte 字符串互补对合并；
- eval 链三处消费：`pks-common backend_utils::filter`（两处：
  eval_filter_op / row 过滤内联臂）、`pks-executor compound::helpers`
  value_matches_filter_op；非字符串值恒 false（fail-closed 方向不变）；
- SIMD 快路径 `scan_kernels` 兜底 `_ => None` 天然回退行级（注释更新）；
- **路由 pin 抓出的连带修复（BATCH-119 §二）**：`pks-sql-compat
  translator_filters::merge_fragments` 同字段「标量 × 算子对象」AND 此前
  整条拒交 DF（`f1 IS NOT NULL AND f1 = TRUE` → diff_bool.slt A 侧静默
  回退，双通道退化）——标量按 `$eq` 归一后并入算子对象；同字段互斥标量
  （`f1 = TRUE AND f1 = FALSE`）→ 顶层 `$and` 包裹（parser logical
  `$and` 已支持，eval 分支交集）；相同标量幂等合并。契约变更：
  `col=9 AND col<=7` 从 Err→DF 改为合并入快路径（旧测试
  `test_filter_eq_plus_range_errs_to_datafusion` →
  `test_filter_eq_plus_range_merges_as_and`）。

**生成器**（`scripts/slt_dualpath_gen.py` v3）：
- `pred_stream_date` 恢复 lt/le/gt/ge/BETWEEN/NOT BETWEEN/AND 区间
  （开闭端点组合 + 全域 + 矛盾区间恒空集）；
- **类交错输出修复饿死**：首版按类分段，assemble 轮转到 target=75 时
  等值面填满、范围类 0 入选（生成产物 grep BETWEEN=0 实测）→ 改
  eq/range/in/interval/or 五类轮转各取一条；selftest 流长门 35→70 并加
  范围/区间存在性断言。

**验证**（2026-10-22/23，本机）：
- date 差分 **150/150 = 100%**（mismatch 0；范围类 46 处双通道全绿——
  修复前 DSQP 面范围类恒 0 行）；**五族差分 660/660 = 100%**（最终
  translator `$and` 兜底版 runner——bool 互斥等值类 A 侧走 `$and` 端到端
  对拍；其余四族仅 GEN_VERSION 头行变化）；variant **173/173 = 100%**
  （merge 改动零回归）；
- `pks-common --lib protocol_types::filter` **44/44**（含
  `parse_str_range_ops_s9` 与 `parse_and_json_branches_s9`）；
  `pks-sql-compat --lib --features sql-compat translator_filters`
  **29/29**（含 `test_filter_eq_plus_range_merges_as_and` /
  `test_filter_is_not_null_and_eq_scalar_merges`）；
  `pks-executor --lib compound` **52/52**（含
  `str_range_operators_lexicographic` / `and_branches_intersection`）；
  `dualpath_route_pin_tests` **绿（330 对）**——translator 全接受，A 侧
  无静默回退；`cargo check --lib` 全链绿（修复窗口内 2m31s）；
- 语料 lint：diff_date 0E/0W；生成器确定性两次逐字节一致。

**边界（诚实登记）**：
- **text 族范围类仍裁**：VARCHAR 字典序受 collation 影响，字节序 ≠ 语言
  序；恢复需先定 collation 语义（另行评估，不在本轮）；
- 差分扩族（numeric/timestamp）未做：源语料可用但需新族夹具与谓词流，
  S9 聚焦范围承载缺口，扩族挂后续；
- 路由 pin：date 范围类 A 记录走 DSQP 快路径由 translate_statement_to_dsqp
  产 Str* 算子（原 f64 降级路径不再命中），pin 测试动态解析记录覆盖。

**环境事故记录（2026-10-23）**：F 盘被仓库根 7 个陈旧 target 目录
（target-night-test 125G / target-probe 33G / target-plan36 17G /
target-night-check 12G / target-v11 7.4G / target-r31 7G / target-v12
6.1G，均 2026-08~09 末次写入）填满至 0 字节，一次文档编辑遇 ENOSPC
把本文件写空——按 AGENTS.md target 治理条清理 7 目录（释放 ~204G）后
从 commit 9db526b48 恢复本文件并重补 S9 内容。后续建议：仓库根 target-*
一律外置（E 盘）或挂 sweep 定期 GC。

### S10 · 生成扩面第三批：text 范围类 + decimal/timestamp 新族 + Ne NULL 双链修复（2026-10-23 落地）

**用户拍板**："继续不要留活茬。"清 S9 边界登记的两项：text 族范围类（collation
语义确定）与差分扩族（numeric/timestamp 探测）。

**text 族范围类恢复**（`pred_stream_text`）：`_ascii_domain` 守卫——行域全
ASCII 才生成 lt/le/gt/ge/BETWEEN/NOT BETWEEN/AND 区间（含域外 miss/恒空集），
非 ASCII 行域整类不生成。**collation 语义声明**：本引擎无 collation 层，
DSQP（Rust String Ord）与 DF（Arrow UTF-8）同为字节序，ASCII 域上字节序 =
C locale = en_US 一致序，oracle 无歧义；retire_when：引擎引入 collation 时
重评审。selftest 补正反两域断言（ASCII 域范围类俱在 / 非 ASCII 域整类缺席）。

**decimal/timestamp 两新族**（探针先行，`target/probe-slt/` 件）：
- **decimal**（DIFF_DEC，DECIMAL(10,2)）：值域 0.25/0.50/1.25/2.50/5.00/
  10.00 全二元精确（f64 精确表示），重复 0.25 行验 eq/IN 多行命中；探针
  实锤 A/B 两侧投影渲染同为 "0.25" 形态、范围/等值计数一致；字面量统一
  两位小数与 scale 对齐（`sql_literal`/`render_value` 增 decimal 分支）。
- **timestamp**（DIFF_TS）：**时间列仅入 WHERE 不投影**——探针实锤 A 面
  storage 渲染空格格式、B 面 DF 渲染 'T' 分隔，投影时间列造双通道假红；
  投影 id 整数对拍过滤语义。纪元零点/同日不同时刻/闰日/重复值/远期 2262
  边界 + NULL 行。渲染分叉记入 FAMILY_META notes。
- 谓词流全类（eq/ne/in/nin/四向范围/between/nbetween/and 区间/or/is-null/
  no-where），流长即形态类总数：decimal 65 对 / timestamp 61 对（不注水）。

**差分轨道从五族扩到七族**（456 对/912 query）：`family_targets` 增
decimal/timestamp；SIMD 投影类型映射增 decimal(R)/timestamp(T)。

**BATCH-123 §一（真缺陷，双链修复）**：新族 ne 类 sweep 16 条全红实锤
**Ne 谓词对 NULL 行 fail-open**——①行级 eval 链 `!eq_json` 对 NULL 取反
恒真（pks-common ×2 + pks-executor，修 `!is_null() &&` 守卫）；②PAX SIMD
快路径读 typed buffer 不看 null_bitmap，NULL 占位值对 Ne 恒真（scan_kernels
收尾按 null_bitmap 剔除）。旧测试 Mongo 风格断言（Null Ne 1 = true）按
SQL 三值契约更新。五族回归 660/660 零扰动。

**BATCH-123 §二（真缺陷，挂账）**：decimal 族 eq 类也红——`filter_rows`
探针铁证 f1 落盘为 `SmallStr(len=0)`：bitcask V3 写侧按值类型编码
（F64→8B），读侧按 schema FieldType::Decimal 解码（4B len+bytes 字符串）
——布局错位产出空串。修复涉 `pks-bitcask/serialize` 同事活跃域，挂账
retire_when；`slt_pks_native_diff` 夜巡 SLT_FILES 暂收窄五族（tasks.json
注记恢复时机）。

**timestamp 边界修正**：'2300-01-01' 超引擎 Timestamp 域（Arrow cast
Overflow，exec_err 2 条）——生成器远期 miss 改 2199-12-31 23:59:59
（域内），重生成后 0 exec_err。

**验证**（2026-10-23，本机）：
- 六族差分（int/text/date/bool/float/timestamp）：**782/782 = 100%**
  （mismatch 0 / exec_err 0）；
- `pks-common --lib backend_utils::utils::filter` **93/93**（Ne 新契约）；
- 语料 lint：七文件 ERROR 0 / WARN 0；生成器 selftest OK（含 text 正反域
  新断言）；
- exec_err 挂账：0（2300 域修正后）。

**边界（诚实登记）**：
- **decimal 族挂账**（BATCH-123 §二）：diff_decimal 130 query 在 bitcask
  写读错位修复前维持红（期望值即真值，红即精确暴露），不入夜巡门禁线；
- route.rs KNN 扩面：仍同事 WIP，让位不变；
- 差分 timestamp 族投影面（时间列值对拍）受 A/B 渲染分叉限制，仅过滤域
  对拍——值渲染统一后可扩（挂 BATCH-123 §二 同期评估）。

### S10 独立交叉验证（本窗口 2026-10-23 02:26–04:00 实跑）

**动机**：不采信任何窗口的自述数字，由本窗口在**当前工作树**上重新实跑一遍。
跑法沿用 S8 的分目录小批（`SLT_CORPUS_DIR=corpus/pks-native` +
`SLT_FILES=<子目录>` + `--features sql-full --test-threads=1`），绕开工友
cargo 的内存争抢；构建外置 `CARGO_TARGET_DIR=E:\pks-s5-build`、
`TEMP/TMP=E:\pks-s5-tmp`（D 盘满）。

**逐目录台账（本窗口实跑）**：

| 目录 | query | pass | mismatch | exec_err | 通过率 |
|---|---|---|---|---|---|
| differential（七文件含 S10 新两族） | 912 | 894 | 16 | 2 | 98.03% |
| variant | 173 | 173 | 0 | 0 | 100% |
| scenario | 22 | 19 | 3 | 0 | 86.36% |
| dsqp | 8 | 8 | 0 | 0 | 100% |
| pax | 36 | 36 | 0 | 0 | 100% |
| integration | 10 | 10 | 0 | 0 | 100% |
| txn | 2 | 2 | 0 | 0 | 100% |
| probe | 7 | 7 | 0 | 0 | 100% |
| basis.slt | 7 | 7 | 0 | 0 | 100% |
| **合计** | **1177** | **1156** | **19** | **2** | **98.22%** |

**与文档声称逐条对账**：

| 声称 | 本窗口复跑 | 判定 |
|---|---|---|
| 五族差分 660/660 | 660/660（bool 60 + date 150 + float 150 + int 150 + text 150） | ✅ 逐位一致 |
| variant 173/173 | 173/173 | ✅ |
| 新语料条数 pairs_v5_a2=26 / pairs_v5_r11=4 / pairs_v6_a3=11 | 26 / 4 / 11 | ✅ |
| dsqp/matrix_summary 8 哨兵 | 8 | ✅ |
| scenario 19/22（3 红 master 已知态） | 19/22，3 红全在 vector_hybrid | ✅ 与登记自洽 |
| 六族差分 782/782（不含 decimal） | 660+122 = 782 | ✅ 口径吻合 |
| probe 7/7、basis 7/7 | 7/7、7/7 | ✅ |
| dsqp_op_matrix 36/36（H1–H6） | 36 passed，H 组 6 例全 ok | ✅ |
| join_autoinfer 15/15 | 15 passed | ✅ |
| dualpath_route_pin 绿（330 对） | 绿 | ✅ |
| pks-common filter 44/44 | 44/44 | ✅ |
| translator_filters 29/29 | 29/29 | ✅ |
| executor compound 52/52 | （在跑） | ⏳ |
| 语料 lint ERROR 0 | ERROR 0 / WARN 2 | ✅ |
| 生成器 selftest ×2 | dualpath + transform 均 OK | ✅ |

**源码面实证**（防"文档写了没做"）：`FilterOp` 五变体 `StrGt/StrGte/StrLt/StrLte/StrBetween`
在 `pks-common/…/filter/op.rs:31–36`；`parse_between_op` 在 `parser/spatial.rs:58`；
`numeric_to_between` 在 `parser/numeric.rs:128` 且被 :103 消费；
`merge_fragments` 同字段 AND 合并/互斥 `$and` 兜底在
`pks-sql-compat/…/translator_filters/entry.rs:370–431`；eval 链三处消费 Str*
（`pks-common backend_utils filter/mod.rs`、`pks-executor compound/helpers.rs`）。

**本窗口独立发现（与 S10/BATCH-123 同源，互为佐证）**：本窗口 02:33 的
differential 复跑早于 S10 修复提交（03:27），独立撞出同一组缺陷：
① DECIMAL 列 `<>` / `NOT IN` 谓词 **fail-open**（NULL 行被静默放行，返回全表）；
② `NOT BETWEEN` / `OR` **fail-closed**（0 行）；③ DECIMAL 值**渲染为空串**；
④ TIMESTAMP `'2300-01-01'` 触发 **Arrow Nanosecond 溢出**（2 条 exec_err）。
两条独立路径得到同一结论 ⇒ 缺陷真实、定位可信。

**⚠️ 当前阻断（诚实登记）**：S10 修复已提交（`15213cc49`），但**修复后的独立复跑
（本窗口待办）尚未做成**，两层原因：

1. **编译一度断裂**（已恢复）：本窗口复跑期间，`route.rs:4853/4958` 引用
   `knn_postfilter_pool` / `MIN_CANDIDATES` / `n` 未定义——同事 KNN post-filter
   活跃 WIP（03:01 改动），03:51 其自行补齐，断裂消失；
2. **cargo 构建锁竞争**（当前）：共享检出同时有 3–4 个 cargo 进程（同事 +
   另一窗口），本窗口的复跑命令排队等锁（`Blocking waiting for file lock`），
   单次 pks-executor lib 重编被反复拖长，1 小时内未跑完。

因此 **`782/782`（六族差分）与 `diff_decimal 修复后转绿` 目前仍属"他窗口自述"，
本窗口尚未二次坐实**。按"不碰同事 WIP"纪律不修 route.rs；待锁释放后补跑并回填
本节（含 decimal/timestamp 的实际红数）。

### S10 交叉验证回填（2026-10-23，第三窗口复坐实）

上节阻断登记的两项待坐实，由本窗口在共享检出编译恢复后（route.rs KNN WIP
03:51 自行补齐）完成。**七族全量复跑（912 query，当前 HEAD=57f4b9f8b，含
2b967f22b 的 S9 前向修复）**：

- **896/912 = 98.25%**；16 mismatch **全部**集中在 `diff_decimal.slt`
  （BATCH-123 §二 bitcask DECIMAL 写读错位挂账缺陷，行号 131–244 ne 类，
  与上节独立发现①互证）；**timestamp 族 0 红 0 err**（'2300'→'2199' 域
  修正生效，上节独立发现④已清）；
- **六族（除 decimal）782/782 = 100%**——上节标注"他窗口自述"的该数字
  二次坐实成立；`diff_decimal 修复后转绿`仍未发生（依赖 §二 修复，预期内）；
- 全量回归补强：`pks-common --lib` **828/828**、`pks-storage --lib`
  **1376/1376**、`pks-executor --lib` **1114/1114**（Ne 语义全局变更的
  三个改动 crate 全量零回归，超出上节 44/44+29/29 的过滤词口径）；
- pg-regress 交叉对照：boolean.slt（HEAD 版，SLT_BOOL_STYLE=tf）65.5%
  为**基线既有态**（18 mismatch 全部为 BOOLTBL 热区行渲染/IS TRUE 族
  引擎缺口，非 Ne 语义回归——ne-flavored 两条同形于 BOOLTBL 缺口）；
  工作树版本 28.8% 中间态系同事 plan65 重生成在途，非回归。

### S10 修复后独立复跑（第三窗口代收尾，2026-10-23 11:4x 实跑）

上节「当前阻断」的复跑待办由另一窗口（plan65 S22/S24a/S25 同窗口）完成——当前 HEAD
（含 `15213cc49` + 今日上午同事批次）、无 cargo 锁竞争（工友批次已退潮）、内存门
34.5GB 过。跑法沿用上节分目录小批，**两轮对照**定案：

- **首轮（误带 `SLT_BOOL_STYLE=tf`）**：844/912 = 92.54%，diff_bool 全线
  `expected [1] got [t]`——跑批环境口径污染（pks-native 语料按规范 bool=1/0，
  tf 是 pg-regress 的口径），非产品问题。教训入账：**pks-native 各族跑批
  不得继承 pg-regress 的 SLT_BOOL_STYLE**。
- **正轮（去 tf）**：**896/912 = 98.25%**，16 mismatch **全部**集中于
  `diff_decimal.slt`（BATCH-123 §二 bitcask DECIMAL 写读布局错位挂账，
  行号 131–358 ne/not-in 类 fail-open + 850–1115 not-between/or
  fail-closed + NULL 行 f1 渲染空串——与上节独立发现①②③逐条互证）；
  bool/int/date/text/float/timestamp 六族 **896/896 = 100%**，exec_err 0。
- **结论**：上节待坐实的两项全部成立——①「六族 782/782=100%」他窗自述
  二次坐实（本轮口径 896/896 含 S7 扩的 bool 族新对）；② decimal 16 红 =
  挂账缺陷本身，非 S10 修复回归。**S10 修复后独立复跑就此闭环**；
  `diff_decimal 转绿`仍依赖 §二 修复（同事 bitcask 域）。
- 台账：`target/s26-diff`（首轮，口径污染存证）/ `target/s26-diff2`（正轮）。

**集成驱动面补扫（同日）**：Ne 语义/`$and` 兜底/Str* 变体的全部集成消费面
复跑绿——dsqp_op_matrix 36 + dsqp_metamorphic 11 + dsqp_operation_boundary
22 + dsqp_spec_drift 3 + dualpath_route_pin 1 + join_autoinfer 15 = **88
用例**；scenario 四套（crypto_gm 4 / hook_matrix 1 / multiform 1 /
time_travel 1）= **7 用例**；协议直连 `$ne` 面 select_route 10 +
select_deep 8 + compound_filter_proptest 6 = **24 用例**。至此 Ne 修复的
消费面（行级 eval ×3、PAX SIMD、协议直连、SQL translator、DSQP 驱动、
场景双通道）全部有绿测覆盖。

### S10 修复的第三次独立复跑 + 夜巡门禁口径缺陷（本窗口 2026-10-25 18:2x–18:4x 实跑）

**动机**：上两节的坐实均在 2026-10-23。此后共享检出又前进 22 个提交
（HEAD `6047050b2`，plan70/plan65 多刀 + BATCH-142 mywire），需确认
**S10/BATCH-123 §一 修复在两天后的新树上无回归**。跑法同前（分目录小批、
`CARGO_TARGET_DIR=E:\pks-s5-build`、`TEMP/TMP=E:\pks-s5-tmp`）；本轮无 cargo
锁竞争（工友批次已退潮，空闲内存 29.9GB）。

**本窗口实测（2026-10-25 树）**：

| 项 | 结果 | 判定 |
|---|---|---|
| `pks-executor --lib compound` | **52/52** | ✅ 补上 §六 对账表末格（此前"在跑"） |
| sweep differential（七族 912） | **896/912 = 98.25%**，16 mismatch 全在 `diff_decimal.slt` | ✅ 与 10-23 逐位一致 |
| ├ 六族（bool/date/float/int/text/timestamp） | **782/782 = 100%**，exec_err 0 | ✅ 无回归 |
| └ `diff_decimal.slt` | 114/130，16 红（L131–358 ne/not-in fail-open、L850–1009 not-between fail-closed、L1081–1128 or/is-not-null） | ⏳ BATCH-123 §二 挂账 |
| sweep scenario（22） | **19/22**，3 红全在 `vector_hybrid.slt`（L110/L117/L123） | ✅ 与 S7 补遗登记自洽 |

**结论**：S10/BATCH-123 §一 的 Ne 语义修复在 10-25 树上**零回归**；
`diff_timestamp` 由 10-23 的 2 exec_err 转为 **0 红 0 err**（'2300'→'2199'
域修正稳定生效）。两条独立路径（本窗口 02:33 首撞 + 10-23 第三窗口复跑 +
本窗口 10-25 第三次）得到同一数字 ⇒ 定案。

**⚠️ 本窗口新发现：夜巡 `slt_pks_native` 门禁口径缺陷（实名登记；decimal 16 条已于 2026-10-27 本窗口修复，见下）**

`benches/tasks.json` 里两个 pks-native 任务的语料口径**不一致**，且宽的那个
挂了硬门禁：

| 任务 | `SLT_FILES` | 门禁 | 当前实测 |
|---|---|---|---|
| `slt_pks_native_diff` | 显式五族（int/text/date/bool/float，**已排除 decimal**） | MISMATCH=1 / RATE=100.0 | 660/660 ✅ |
| `slt_pks_native` | **`@all`**（`collect_tests` 递归、无排除清单 ⇒ 含 `differential/` 七族 + `scenario/`） | MISMATCH=1 / RATE=100.0 | **19 红 ⇒ 必挂** |

三条证据链：
1. `collect_tests`（`tests/slt_corpus_runner.rs:7044`）纯递归 `read_dir`，
   `.slt`/`.test` 全收，**无排除机制**——S10 收窄 `slt_pks_native_diff`
   为五族时，`@all` 侧的 `diff_decimal.slt` 并未同步排除；
2. 门禁语义 `SLT_GATE_MISMATCH=1` → `assert_eq!(g.queries_mismatch, 0)`
   （`slt_corpus_runner.rs:7868`），**任何 1 条 mismatch 即 panic**，
   叠加 `SLT_GATE_PASS_RATE=100.0`；
3. 本窗口实测 `@all` 分母内的红：`diff_decimal` 16 + `vector_hybrid` 3 =
   **19 条**（variant/dsqp/pax/integration/txn/probe/basis 实测全绿），
   全量 pass_rate ≈ **98.39%** < 100.0。

⇒ **`slt_pks_native` 夜巡每夜必红、必进 failures 台账**，把真实回归淹没在
两条已知挂账里（decimals 的 BATCH-123 §二 属同事 bitcask 域，最近 40 提交
无相关修复；vector_hybrid 3 红的修复仍在 `knn-fastpath-20261022` 分支未合
master）。

**修复选项（待定，本窗口未擅自改门禁）**：① `@all` 改显式目录列表并排除
`diff_decimal.slt` / `scenario/vector_hybrid.slt`，恢复时机挂钩 BATCH-123
§二 与 knn-fastpath 合入；② 给 runner 增加"已知挂账豁免清单"（file+line
锚定，沿用 SQLite 语料 `corpus_error_verified` 同款机制，不进 mismatch
计数但留台账）；③ 门禁降级为"红数不增长"（对比上一夜台账）。本窗口推荐
②——①会让 `@all` 失去"新语料自动纳入"的价值，③丢失绝对基线。

**⚠️ 当前阻断（诚实登记）**：共享检出此刻**编译断裂**——
`crates/pks-datafusion/src/timestamptz_micros_cast.rs`（未跟踪新文件，
另一窗口 18:33 活跃编辑中）已挂进 `lib.rs:92` 且**无 cfg 门**，5 个 error
（`Transformed` / `LogicalPlan` unresolved import、`Expr::Cast` 元组变体误写
为结构体变体）。受此影响，本窗口的**两项待办未跑成**：① 我的 S5 场景驱动
四套在 10-25 树上的回归复跑；② `@all` 单次门禁的**决定性实测**（上表 19 红
系分目录实测加总推定，非 `@all` 单跑）。按纪律不碰他人 WIP，待其恢复后补跑
回填本节。

**✅ 2026-10-27 本窗口结案更新（叠加于上节口径分析）**：上节所述 `@all` 19 红 =
`diff_decimal` 16 + `vector_hybrid` 3。本窗口 decimal 16 条已随 §二 布局修复 +
executor 复合路径 decimal 数值感知修复全数转绿、豁免摘除，故 `@all` 侧红数由 19
降至 **3**（`vector_hybrid`，BATCH-117，修复在 knn-fastpath-20261022 未合 master、
仍走豁免）；`slt_pks_native_diff` 由五族（静默 0 文件）恢复为七族（带 `differential/`
前缀），912/912 全绿。原"必挂"判定已不成立——仅 `vector_hybrid` 3 仍依赖豁免，待
knn-fastpath 合 master 后摘除即全清。

---

### S11：门禁豁免机制落地 —— `known_defect_waiver`（2026-10-25，用户授权方案 ②）

上节三个选项，用户授权 **② runner 侧豁免清单**。落地时做了一个**关键设计调整**：
没有直接复用 `corpus_error_verified`，而是新增**语义相反的平行类别**。

#### 为什么不复用 `corpus_error_verified`

复用是最小改动，但会把两个相反的根因混为一类：

| | `corpus_error_verified` | 本次 19 条红 |
|---|---|---|
| 根因 | **语料错、引擎对**（pinned 期望经 SQLite 3.49.1 实跑复核与 SQLite 自身输出不符） | **引擎错、语料对**（bitcask DECIMAL 布局错位 / 向量 NULL 距离） |
| 台账证据 | SQLite 复核结论 | 缺陷台账指针（BATCH-xxx / 分支名） |

混用的真实代价：引擎缺陷被记成"语料问题" ⇒ 缺陷台账指针丢失 ⇒ **修复合入后
无人回来摘除条目** ⇒ 真回归被静默豁免成绿。这比夜巡红更危险，故单列一类。

#### 落地内容（`tests/slt_corpus_runner.rs`）

新增 `known_defect_waiver` 类别，与 `corpus_error_verified` **同为豁免**（不进
`result_mismatch`、不阻断 `SLT_GATE_MISMATCH`、计入 pass_rate 分子），但分类独立。
接线 8 处：头注释类别表 / `FileStats` 计数字段 / `KNOWN_DEFECT_WAIVERS` 常量表 /
`known_defect_waiver()` 查询函数 / mismatch 分流三分支 / `fold_global` 累加 /
`pass_rate_of` 分子 / 台账总览·每文件表·明细排序·控制台输出。

**豁免条目 19 条**（file+line 精确锚定，全部带缺陷台账指针）：
- `differential/diff_decimal.slt` **16 条** → BATCH-123 §二（同事 bitcask 域）。
  三种外显形态：① 谓词 **fail-open**（`<>` / `NOT IN` 被静默丢弃，返回全 7 行、
  含 NULL 与等值行）；② 谓词 **fail-closed**（`NOT BETWEEN` / 多分支 `OR` 恒 0 行）；
  ③ DECIMAL **值渲染空串**（写侧按值类型编码 / 读侧按 schema 解码，布局错位）。
- `scenario/vector_hybrid.slt` **3 条** → BATCH-117 / `knn-fastpath-20261022`
  （修复在该分支未合 master）：聚合被向量谓词打散、距离谓词误命中 NULL 行、
  NULL 向量距离算出 0.0（应 propagate NULL 而非落 0）。

#### 落地中发现的三个坑（复用者必读）

1. **RESUME 反序列化硬失败**：`ResumeLedger` 会反序列化上一轮 partial 台账的
   `FileStats`，改动前生成的台账没有新字段。serde 缺字段是**硬失败不是降级**，
   会让 RESUME 整条崩。新字段必须带 `#[serde(default)]`。
2. **`FileStats` 字面量构造**：`run_file` 里有一处 `FileStats { file, bytes, ..Default::default() }`
   字面量——所幸用了 `..Default::default()`，新增字段自动补 0，未编译失败。
   若哪天改成全字段显式构造，新增字段会被漏掉。
3. **行号漂移是设计的一部分**：`VERIFIED_CORPUS_ERRORS` 锚定只读外部语料（行号
   天然稳定）；`KNOWN_DEFECT_WAIVERS` 锚定**本仓自有语料**（会随引擎演进重生成）。
   漂移时命中数下降、退化成 mismatch 令门禁变红——**这是期望行为**，逼迫重新确认
   缺陷是否仍存在，而非静默豁免。漂移后须同步更新行号并复核台账指针仍有效。

#### 准入与退出纪律（写入 `KNOWN_DEFECT_WAIVERS` 注释）

**准入三条（缺一不可）**：① 根因已定位到 file:line 级；② 有明确归属（同事域 /
分支待合 / 排期），非无人认领；③ 缺陷台账指针可复验。
**退出**：修复合入 master 后**必须**摘除对应条目——残留会让真回归静默变绿。

**已做（2026-10-27 本窗口）**：`slt_pks_native_diff` 的 `SLT_FILES` 已恢复七族（带
`differential/` 前缀——原五族写法缺前缀、`expand_file_list` 直接 join corpus_root
解析到不存在路径、实际 0 文件静默失灵，一并修正）。decimal 两族（diff_decimal
130/130、diff_timestamp 122/122）随 §二 布局修复 + executor 复合路径 decimal 数值
感知修复全数转绿，16 条 decimal 豁免已从 `KNOWN_DEFECT_WAIVERS` 摘除（仅留
`scenario/vector_hybrid.slt` 3 条，BATCH-117 / knn-fastpath-20261022 未合 master）。
七族差分 912/912、0 mismatch、0 known_defect、pass_rate 100.0（E:/pks-s5-build 复用
全引擎产物实证）。恢复七族不再依赖豁免清单生效——decimal 红已根治。

#### ⚠️ 验证期间发现：HEAD 存在多处"提交不完整"断裂（协作风险，非本改动引入）

为在不碰他人 WIP 的前提下验证，本窗口用 `git worktree` 拉了一份干净 HEAD
（`bd5f784e6`）副本。**该 HEAD 编译不过，且断裂不止一处**：

| 断裂点 | 现象 | 性质 |
|---|---|---|
| `pks-vector` `hnsw/insert.rs:299` | 调用 `decompress_layer_into`，但该方法只存在于**主树未提交的** `ans.rs:51` | 调用点与方法定义未同批提交 |
| `pks-sql-compat` `parser/mod.rs:10` | `mod rewrite_sequence_options;` 已提交，但**文件本身未提交**（主树有该未跟踪文件） | mod 声明与文件未同批提交 |
| `pks-sql-compat` `range_constructors.rs:510/650` | `fn signature()` 缺 `&`（21:03 已自行修复） | 编辑中途态 |

共同模式：**一个逻辑改动被拆成多次提交，中间态落到 master**。任一时刻 `git pull`
的人拿到的都是编译不过的树；CI 若在此窗口触发也会红。

**本窗口的处理**：未改动任何他人文件。验证改在**主树工作树**进行（它含全部未提交
修复，是唯一自洽的树）；worktree 副本里只对 `pks-vector` 那一处做了等价临时修补
（脚本在 `E:\pks-s5-build\patch_wt.py`，仅作用于一次性副本，不回流不提交），
随后发现第二处断裂即放弃副本路线。

**建议（待你决策）**：提交前跑一次 `cargo check --all-targets`（或至少
`--workspace`）作为提交自检；多文件联改动用**单提交**承载，别把"加调用"和"加定义"
拆成两笔。

#### ⚠️ 附带发现：`variant/pairs_v2.slt` UPPER/LOWER 谓词回归 3 条（同事域，未定位到人）

豁免落地后 `@all` 门禁的**剩余 3 红**不在挂账清单里，是新出现的真回归：

```
variant/pairs_v2.slt:236  SELECT code FROM hetero_t WHERE UPPER(tag) = 'X'    → got 0 行（expected 1）
variant/pairs_v2.slt:270  SELECT id FROM users WHERE UPPER(name) = 'ALICE'    → got 0 行（expected 1）
variant/pairs_v2.slt:276  SELECT id FROM users WHERE LOWER(name) = 'bob'      → got 0 行（expected 1）
```

**事实链（本窗口实跑，非推断）**：
- 10-23 / 10-25 02:33 本窗口两次复跑 variant 目录均为 **173/173 = 100%**；
- 10-25 21:33 复跑（`@all` 与 `variant` 单跑两种口径都验过）为 **170/173**，
  3 红全在 UPPER/LOWER 谓词 ⇒ **回归落在 02:33 之后**；
- 非本窗口改动引入：本次改动只改 mismatch 的**分类**，不触碰引擎执行路径；
- 三处共同形态：谓词里对**列**套 UPPER/LOWER 后与字面量比较，结果恒 0 行
  （疑似表达式谓词被静默丢弃 = fail-closed，与 BATCH-123 ② 同族外显）。

**已排除**（各花一次 grep 实证，不重复排查）：
- `b4a1a6bf8`（BATCH-142 §五 Utf8 列隐转）：`rewrite_string_numeric_coercion`
  对 `UPPER(tag)='X'` 的左段判 `lhs_plain=true` → 走 `continue` **不改写**；
- `333ce32a4 / 7698b2fb6`（SIMILAR TO router 修复）：未触及谓词翻译路径。

**待办（本窗口不做，属同事域）**：定位 02:33 之后哪个提交动了标量函数谓词的
下推/求路径。复现命令（约 1 分钟，需工作树可编译）：

```powershell
$env:SLT_CORPUS_DIR='corpus/pks-native'; $env:SLT_FILES='variant'
$env:SLT_LEDGER_DIR='target/slt-ledger-variant-recheck'
cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1
```

注：夜巡 `slt_pks_native`（`@all` + `MISMATCH=1`）会因这 3 条**继续红**，
豁免清单只吃掉了已挂账的 19 条。回归修复前，门禁不会全绿。
