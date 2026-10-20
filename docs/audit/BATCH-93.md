# BATCH-93：pg_catalog 批 B 首刀——information_schema 可更新性三列 + timezone 两表

> 2026-10-20。plan63 批 B（矩阵 v2 §四"可接"项，无同事占用）首刀三切片：
> updatable_views.slt（35 处 is_updatable）与 sysviews.slt（utc_offset 4 处）
> 两矿。验证状态：单测 3/3 绿 + 双 feature 配置编译绿（中断前快照），
> 语料复跑待同事时钟二刀 WIP 编译恢复后补（见 §五）。

## 一、矿点（语料实证）

| 语料 | 缺失面 | 断言形态 |
|:---|:---|:---|
| updatable_views.slt | information_schema.views 缺 `is_updatable`/`is_insertable_into`/`is_trigger_updatable`；columns 缺 `is_updatable` | 35 处 SELECT；ro_view1-20 期望 NO、rw_view14-16 期望 YES；列级 `upper(b)`→NO、`a AS aa`→YES |
| sysviews.slt | `pg_timezone_names`/`pg_timezone_abbrevs` 落 catch-all 空 schema（只有单列 value） | `count(distinct utc_offset) >= 24`（4 处，含 SET timezone_abbreviations 变体后复测） |

## 二、实现

### 切片 1+2：视图可更新性（新模块 `context/view_updatable.rs`）

PG 语义镜像（information_schema 口径，比 DML 改写器宽——PG 同款两口径分立）：

- **表级**（views.is_updatable / is_insertable_into 同值）：单基表纯 SELECT、
  无 DISTINCT/GROUP BY/HAVING/LIMIT/OFFSET/集合操作/WITH/多基表/JOIN、
  FROM 是裸表、基表本身可更新（entity_graph 有 = 实表）⇒ YES。
  **表达式列与重复列不否决表级**（rw_view15 `upper(b)` / rw_view16 `a AS aa`
  ⇒ 表 YES）。
- **列级**（columns.is_updatable）：裸基表列（含别名裸列）⇒ YES；
  表达式/函数/系统列 ⇒ NO。实表恒 YES。
- `is_trigger_updatable` 恒 NO（PKS 无触发器可更新通道——诚实报告）。
- 解析件复用：`df_view_dml::table_factor_name` 升 `pub(crate)`；模块
  `df_view_dml` 升 `pub(crate) mod`（crate 内可见）。
- **feature 门控**：分析器依赖 sqlparser（sql-compat 可选依赖）；非
  sql-compat 下 fn 级 cfg 降级为恒 NO（目录保守报告，不谎报可更新）。

### 切片 3：pg_timezone_names / pg_timezone_abbrevs（pg_catalog_ext.rs）

- 两表从 catch-all 空 schema 升为**具体 builder**：`utc_offset` 用
  `Interval(MonthDayNano)`（PG interval 语义，offset 秒 → nanos）。
- 数据：`timezone_entries()` 41 行 IANA 代表（UTC-11..UTC+14，含 +05:45
  加德满都、+12:45 查塔姆等非整点族）+ DST 代表行；`timezone_abbrev_entries()`
  40 行常用缩写（含 IRST/AFT/NPT/MMT 非整点补充——distinct offset 36 ≥ 24）。
- **arm 顺序踩坑**：catch-all 守卫 arm `_ if PG_CATALOG_TABLES.contains(&name)`
  在具体 arm 之前，Rust match 按序命中——新 arm 插在 pg_authid 后被守卫吞掉
  （首轮测试实锤：`No field named utc_offset. Valid fields are
  pg_timezone_names.value`）。修复 = 两 arm 移到守卫之前。

## 三、回归测试（router/information_schema_tests.rs +3）

1. `batch_b_views_updatable_columns`：rw_v15（表达式列）/rw_v16（重复列）
   ⇒ YES；ro_v1-8（DISTINCT/GROUP BY/LIMIT/UNION/WITH/无 FROM/双基表/子查询）
   ⇒ NO；is_insertable_into 同值；is_trigger_updatable 恒 NO。
2. `batch_b_columns_updatable_flag`：实表列恒 YES；视图裸列 YES、upper(b) 列 NO。
3. `batch_b_pg_timezone_offsets`：两表 `count(DISTINCT utc_offset) >= 24`。

测试自身两处勘误（方法学）：①SELECT 未带 is_trigger_updatable 却从结果取列
（缺列 panic）——断言面先对齐投影面；②`>=` 表达式返回 BooleanArray，
col_strings 只认 StringArray——SQL 侧 CASE WHEN 转文本（不给助手加类型分叉）。

## 四、编译验证（中断前快照）

- `cargo check -p pks-datafusion --lib`：0 错误
- `cargo check -p pks-datafusion --lib --features sql-compat`：0 错误
- `cargo test -p pks-datafusion --lib --features sql-compat batch_b`：3/3 绿

## 五、遗留：语料复跑被同事 WIP 编译中断挡

`cargo test --test slt_corpus_runner --features sql-full` 需整树 sql-full
组合编译；同事**时钟二刀 WIP**（`rewrite_temporal_special.rs` untracked +
parse_sql.rs 改动，2026-10-20 03:20 仍在编辑）当前中间态编译不过：
`parse_sql.rs:27 expected &str, found String`（其新函数返回值未接上）。
按纪律不碰同事 WIP 文件。**待其编译恢复后补跑**：

```bash
SLT_CORPUS_DIR=corpus/pg-regress-slt \
SLT_FILES="test_setup.slt,updatable_views.slt,sysviews.slt" \
SLT_SHARED_CATALOG=1 SLT_LEDGER_DIR=target/slt-ledger-b93 \
cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1 --nocapture
```

预期：updatable_views 的 35 处 is_updatable 查询与 sysviews 的 4 处
utc_offset 断言从 query_exec_error（No field named）转为通过/结果对拍；
views 域 8.3% 基线应显著抬升（复跑后回填实测值入本文件）。

## 六、改动清单

- crates/pks-datafusion/src/context/view_updatable.rs：新增（分析器 + 非
  sql-compat 降级）
- crates/pks-datafusion/src/context/mod.rs：+mod view_updatable
- crates/pks-datafusion/src/context/information_schema_ext.rs：views +3 列
  （分析器接线）、columns +is_updatable（列级 flags）、ColumnsBuilder 扩列
- crates/pks-datafusion/src/context/pg_catalog_ext.rs：timezone 两表具体
  builder（arm 置于 catch-all 之前）+ 两数据函数
- crates/pks-datafusion/src/router/df_view_dml.rs：table_factor_name
  pub(crate)；mod 声明 pub(crate)
- crates/pks-datafusion/src/router/information_schema_tests.rs：+3 测试

## 七、语料复跑实测（2026-10-20，阻塞解除后补跑）

命令（`SLT_BOOL_STYLE=tf` = PG 文本布尔口径；默认 01 是 SQLite 口径）：

```bash
SLT_BOOL_STYLE=tf SLT_CORPUS_DIR=corpus/pg-regress-slt \
SLT_FILES="test_setup.slt,updatable_views.slt,sysviews.slt" SLT_SHARED_CATALOG=1 \
cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1
```

| 文件 | 结果 | 说明 |
|:---|:---|:---|
| sysviews.slt | **19/19 全绿** | 4 处 utc_offset 断言 + 8 张运行时目录全过（布尔自 `1` 修正为 `t` 后） |
| updatable_views.slt | 7 pass / 44 mm / 17 exec_err | 信息面查询（line 42/69）已从「缺列 exec_err」转为「正常执行+值对拍」；剩余为下游三件（见下） |
| test_setup.slt | 0q / 13 stmt_err | fixture 前置，stmt 面另有归属 |

### 复跑中新增的切片（同日报）

1. **information_schema.tables.is_insertable_into**（块内语句 `SELECT ... is_insertable_into
   FROM information_schema.tables` 首轮实锤缺列）：基表/临时表 YES、视图按分析器
   （与 views.is_updatable 同口径，helper `view_auto_updatable` 收敛避免双实现）。
2. **8 张运行时目录具体化**（pg_config 25 行 / pg_settings 21 个 enable_* 键 PU 默认值 /
   pg_locks 1 行 / pg_stat_slru 10 行 / pg_stat_wal 1 行 / pg_backend_memory_contexts
   level=0 单行 / pg_hba_file_rules error NULL / pg_ident_file_mappings 空表）——
   全部保持"兼容目录"诚实口径（无内核对应结构处零值/默认值，注释明示）。
3. **序列注册进 DF 会话**（session.rs::register_all）：last_value/log_cnt/is_called，
   每 SQL 重建保新鲜；`CREATE VIEW ro_view19 AS SELECT * FROM uv_seq` 由
   table-not-found 转可建（视图 enumeration 18→19 行）。

### updatable_views 残留三件（已定性，各自独立批）

1. **rw_view14 `ctid`**：PG 系统列需 provider 按名注入虚拟列且不进 `SELECT *`——
   独立特性（系统列族 ctid/xmin/xmax/tableoid），不属目录面；
2. **DML-through-view 状态分叉**（line 180/284）：probe3 实证
   `INSERT INTO base_t SELECT i, 'Row '||i FROM generate_series(-2,2) g(i)`
   别名绑定本身正确（值全对）；分叉来自语料中段大量视图 DML 的语义差
   （df_view_dml 域，已有单测覆盖基线）；
3. **runner rowsort 口径**：pinned 侧按 PG 数值序写、actual 按字典序排
   （"-1" < "-2"），负数多行结果系统性 mismatch——harness 全量口径问题
   （影响整条 pg-regress 线），需独立批全量验证后修，勿夹带。

### 代码级验证

- `cargo check -p pks-datafusion --lib`（default）0 错误；
- `cargo check ... --features sql-compat` 0 错误；
- `cargo test -p pks-datafusion --lib --features sql-compat batch_b`：**4/4 绿**
  （views/columns 判定、tables.is_insertable_into、timezone、运行时目录行数）。

## 八、v17 全量基线（2026-10-20，P0 校准）

**命令口径**：`SLT_BOOL_STYLE=tf`（PG 文本布尔）+ `SLT_SHARED_CATALOG=1` +
`test_setup.slt` 前置 + 分三段（208 文件 / 每段新库——单进程 210 文件会在
累积 95 文件后触发内存熔断，见下）。

**聚合结果**：211 文件（test_setup 每段一次）、queries **8,975** /
pass **1,417 = 15.79%** / mismatch 2,323 / exec_err 5,234；
statements 24,338（ok 13,500 / err 10,756）。

**与旧基线对比（口径不同，仅指示）**：v9 为 pass 6.61%（563/8,621）、
v6 为 4.98%（429/8,621）——v17 提升主因：布尔口径校准（此前未带 tf，
所有布尔返回值系统性 mismatch）+ 批 B 信息面 + 夹具前置。

**分域（v16 矩阵 → v17）**：views **8.3% → 18.4%**（批 B 直接收益）；
aggregates 8.6%→9.9%；window 3.2%→4.9%；join 3.7%→3.2%（持平）；
timestamp 0%→1.6%（同事时钟批次 + 口径）；boolean 61.8%；float 52.2%；
json 39.3%；strings 31.5%；date 29.7%（域分子口径按文件集粗映射，仅趋势）。

**新发现（两件，均需独立批）**：

1. **挂死文件**：`collate.windows.win1252.slt:59` 单语句 >60s 硬杀 → runner
   丢失 + 内存熔断（进程驻留 8.5GB）。实证两轮：不 skip 时全批止步
   19~95 文件。复跑必须 `SLT_SKIP_FILES="collate.windows.win1252.slt"`。
   该文件死循环 + 泄漏为独立缺陷（同步物化不可取消，任务③线程分离域）。
   > **2026-10-20 晚 BATCH-96 根因修正**：非死循环/写路径阻塞，而是日期批
   > `rewrite_temporal_special::strip_kw` 对非 ASCII 文本按字节 `split_at`
   > 的 char-boundary panic（worker 崩溃不发送结果 → 看门狗 60s 误记挂死）。
   > 已修（字符边界守卫 + 回归测试），整文件 1.1s 跑完（62q/47 pass），
   > `SLT_SKIP_FILES` 可解除。
2. **rowsort 排序口径**（影响 2,323 mismatch 的系统性类）：runner 对 actual
   按**字符串字典序**排序、pg-regress pinned 块按 **PG 数值序**——负数/
   多位数结果系统性错位。实证：probe4（期望按字典序写 -1,-2,0,1,2）零
   mismatch；probe3（期望数值序 -2..2）mismatch。修法候选 = rows_match
   双侧同规排序（需三段基线前后对拍，牵动全部语料，独立批）。

## 九、§八 勘误（2026-10-20 晚，跨窗口对账后）

**§八 的"此前未带 tf"论断错误**——v15（61d445464）已做 tf 口径修正
（+450 pass → 15.82%），v16（828164c15）tf 定基 **1,546 pass / 17.81%
零硬杀**（plan63 v16 节入账，台账 `target/slt-ledger-pgregress-v16-seg*`）。
§八 拿 v9（6.61%）当参照系是过期口径，"翻倍"表述作废。

**v17（1,417/15.79%）vs v16（1,546/17.81%）= -77 的逐文件解剖**（已做）：

| 类别 | 构成 |
|:---|:---|
| UP（真实收益，+~170） | jsonpath +137（**实为 BATCH-94 rowsort 修复的先导效应**——v17 跑时该修复已在工作区？否——v17 先于 B94。实为 jsonpath 渲染器批 M WIP 收益）、sysviews +12（批 B）、date/horology/timestamptz/updatable_views +14（批 B + 时钟 WIP） |
| DOWN（v17 当轮毒化连锁，-~230） | int8 44→12（poisoned_at=852）、union 38→19（poisoned_at=926）、jsonb 348→255（poisoned_at=4189）、jsonb_jsonpath 251→228、boolean 46→34、int2/4、collate、float8、join、subselect、select_implicit 等 17 文件——**v16 同文件无毒化**，为 v17 当轮分段顺序/时序差异放大的毒性连锁，非代码回归 |
| 文件集差 | v17 跳过 collate.windows.win1252（-2 pass）；v17 多收 window.slt（v16 段清单漏排，+11） |

**结论**：v17 不能作为对拍基线（毒化噪声 ~230 pass 淹没信号）；后续对拍
以 **v16（提交态定基）** 或 **B94（本工作区 + rowsort 修复后，16.91%）**
为准。pg_input_*（217 条）等指纹优先级从 v16/B94 指纹重读，§八 的指纹
排序不作为依据。
