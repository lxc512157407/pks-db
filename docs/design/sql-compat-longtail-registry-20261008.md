# SQL 兼容长尾指纹分类登记册（plan61 P1.2，2026-10-08）

> 状态行（changelog）：v1 2026-10-08 初版三分；v2 2026-10-10 plan62 F-02①②
> 部分收编翻账（位运算族移位解析+位非 UDF 已收、49R bytes_bitop 死代码
> 修复生效；string_agg SEPARATOR 42 条已收、日期族 9 函数已收；明细见
> docs/plans/plan62 §收编进展）。B/C 类与未点名 A 类状态不变。
> 对象：mtr v5 基线（`target/slt-ledger-mtr-baseline-v5/`）17305 stmt err 中
> **Top30 之外的约七成长尾**。上游 Top30≈5000 归类见 plan60 §9.3.6（catalog
> 跨文件摩擦 / 方言解析拒绝 / 未实现函数 / 类型强制 / info_schema）。
> 方法：③⑤ 复刻（`scripts/slt_err_mine_map.py` 域分类）+ 长尾精细化二轮
> （`scripts/slt_err_tail_classify.py`，两轮探针采样定型）。
> 口径：entries 每文件上限 50（有偏样本），全量数以 kind_counts 为准——
> 下表为 entries 分布（占比按长尾桶 5648 归一），趋势判定可用，精确计数不可用。

## 一、长尾总体三分（entries 5648，分类器命中 5026，残余 ~620 待下轮）

| 分类 | entries | 占比 | 含义 |
|---|---|---|---|
| **A 可收编**（真缺口） | 3262 | 65% | 有明确收编路径的引擎/方言缺口 |
| **B 合理拒绝**（定位不符） | 1211 | 24% | MySQL 专有且与 PKS 定位不符——诚实拒绝资产，**勿当缺口** |
| **C 语料/环境摩擦** | 553 | 11% | 语料假设的 MySQL 运维面/runner 议题，非引擎账 |

## 二、A 类域明细（收编路径 + 主文件）

> v2 翻账（2026-10-10，plan62 F-02①②）：位运算族**部分收编**——`<<`/`>>`
> 移位（PksDialect supports_bitwise_shift_operators）+ `~` 位非（bit_not/
> bytes_bitnot UDF 文本桥）已通；49R bytes_bitop 三处死代码修复（uniform
> 签名不匹配静默折 NULL / 列形态直出 NULL / hex 文本出参双重编码）。挂账：
> X'FF' 十六进制字面量落库 Utf8 文本形态（insert 侧，hex(b)="4646" 双重
> 编码实锤）。string_agg SEPARATOR 子句 42 条已收（df_compat AST 改写折
> 第二参）；LargeUtf8 显示兜底已修（to_json 分支）。日期族 9 函数已收
> （dayname/monthname/last_day/dayofweek/dayofyear/weekday/quarter/
> time_to_sec/period_add）。A 类其余域状态不变。

| 域 | entries | 收编路径 | 主文件 |
|---|---|---|---|
| 未点名 Invalid function | 1580 | 按点名逐函数过白名单（sql-compat math_functions 同款 16 处批量模式） | gis-precise/gis/locking_service |
| sqltorel-ast 节点缺口 | 507 | DF planner 节点逐个接线（按点名） | func_str/ctype_collate/ctype_utf8 |
| 位运算/BINARY 类型 | 246 | ~~V3 typed 位运算接线 + BitwiseNot 一元~~ → v2 已收编（移位+位非），残余 X'FF' 落库形态挂账 insert 侧 | func_bitwise_ops/varbinary |
| string_agg 类型强制 | 229 | ~~聚合函数签名对齐~~ → v2 SEPARATOR 42 条已收；delimiter 非字面量维持诚实拒绝 | func_gconcat/ctype_uca |
| MySQL 日期函数缺口 | 89 | ~~sql-compat date_functions 域逐函数~~ → v2 已收 9 函数（~76 条指纹面） | func_time/time_zone |
| 时间字面量解析 | 81 | temporal literal 形态补全 | temporal_literal/strict |
| 物理计划-算子缺口 | 67 | DF 物理算子逐个接线（按点名） | group_by/derived_correlated |
| 窗口函数 RESPECT/IGNORE NULLS | 52 | DF 窗口子句接线 | lead_lag |
| INSERT..ON DUPLICATE / UPDATE..FROM / SQL 类型 / cast / 位运算推断 | ~250 | upsert 双语义已具、UPDATE 多表、typed 列、cast 形态（分散小域） | 多文件 |

## 三、B 类域明细（合理拒绝，收编=背离定位）

| 域 | entries | 拒绝理由 |
|---|---|---|
| EXPLAIN 形态差异 | 468 | 输出格式是展示面（v1.2 边界：pgwire EXPLAIN 仍拒） |
| MySQL 专有函数-会话/元数据 | 246 | 会话元数据函数（connection_id/user() 等）语义面不同 |
| 锁服务函数族 | 243 | get_lock/release_lock/is_free_lock——PKS 锁模型=表 2PL+事务 |
| 字符串主键（Item2 域） | 79 | engine key:i64 约束（门② 2.3% 判不扩 trait） |
| 正则方言差异 | 78 | MySQL PCRE 子集 vs Rust regex crate（无回头断言等） |
| FK 约束-语料值域 | 74 | FK enforcement 已实现；失败=语料数据与约束不匹配 |
| XML 函数族 | 23 | MySQL XML 扩展；PKS 无 XML 定位 |

## 四、C 类域明细（语料/环境摩擦）

| 域 | entries | 性质 |
|---|---|---|
| perf_schema 运维观测库 | 277 | MySQL 专有运维库；PKS 观测走 pks-obs/metrics |
| 存储过程 CALL 浅层 | 80 | G-09 已知边界：CALL 注册制，语料假设全量过程 |
| 事务上下文摩擦-runner | ~180 | SLT 语句缺事务上下文 / 锁竞争 5s 超时——runner threading 议题 |

## 五、与 Top30 归并后的全量判读（17305 全量）

```
合理拒绝 + 语料摩擦（B+C+Top30 的①②⑤）≈ 17305 × ~55%
真缺口 A（Top30③④ + 长尾 A）           ≈ 17305 × ~45% → 按点名可收编
```

**结论**：75.9% 通过率是"诚实基线"——过半 err 是定位性拒绝/语料摩擦；
A 类缺口按点名可逐项收编（sql-compat math_functions 的 16 处批量模式是
已验证的收编样板）。**"create.slt 跨文件 catalog 死循环"已勘误**（见 §五.1）。

### §五.1 挂死勘误（2026-10-08 二分定位，2026-10-08 深夜实证）

plan60 §9.3.6 记录的「create.slt 在 @all 上下文死循环」**张冠李戴**：
- create.slt **单文件 1.26s 跑完**（648 语句全过）；
- 真实挂死点 = **`CREATE TABLE ... LIKE` 类语句**（@all 上下文挂死在
  explain_dml.slt `create table t3 like t2` / 1..147+create-big_myisam
  复现集挂死在 create-big_myisam.slt `create table t2 like t1`）；
- **竞态非确定性**：同一文件集三跑两过一挂（诊断代码插入即消失）——
  时序敏感，非确定性死锁；
- **机制**（已证实的部分）：runner 是 current_thread tokio，`tokio::time::
  timeout` 的 timer 依赖同线程推进——语句内同步阻塞（schema_lock 等待或
  其余同步点）会让 60s timeout **永不触发**，表现为永久挂死；
- **未决**：阻塞的持锁方是谁（单线程内何原语长期持有）需栈级证据
  （SLT_LOCK_DIAG=1 已布点：create_table 锁等待前哨，方案
  `scripts/check-doc-links.sh` 同款 env 开关纪律）；
- **处置**：SLT_SKIP_FILES 三文件维持跳过（防跑批被打断）；root-cause
  继续挂账为独立议题（非 create.slt 语义问题）。

## 六、点名小项（plan61 P1.2 挂账项，跨类）

1. **INSERT RETURNING**：sqlparser `Insert` 的 `returning` 臂未消费——A 类小件，
   executor insert 路径加返回投影（DSQP response 已支持 rows）。
2. **ALTER COLUMN TYPE 真实变更**（G-02 storage 钩子）：现 alter_table 只改
   schema 元数据，存储值不转换——A 类中件，需 pax 列重写钩子。
3. **create.slt root-cause**：跨文件 catalog 泄漏（PksSltDb::new per-file
   隔离的语义后果），B/C 类摩擦但阻塞全量跑批完整性——建议独立议题。

## 七、复现

```bash
py scripts/slt_err_mine_map.py target/slt-ledger-mtr-baseline-v5/slt-ledger-latest.json
py scripts/slt_err_tail_classify.py target/slt-ledger-mtr-baseline-v5/slt-ledger-latest.json
```
