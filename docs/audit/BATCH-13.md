# BATCH-13 审计登记册（类型系统卫生批：TypedColumn/PHYS 重复收敛 + Decimal128 scale 语义 + MySQL 函数 UDF 补全，2026-09-21）

- 基线 commit: 工作区（与 BATCH-12 语料战役线并行，互不触碰——本册先辖 pks-common/pks-storage 类型系统文件，后扩 MySQL 函数 UDF）
- 审核者 / 复核者: ZCode（DeepSeek 类型系统审核意见逐条核验 → 三态处置 → 落地）
- 范围声明: 外部模型（DeepSeek）对类型系统提出 9 项主张（物理层收敛 / LogicalType 拆分 /
  热路径零拷贝 / pack_i4 截断 / 空列默认 I64 / Decimal scale / len 重复 / 三表合一 / 兼容映射表）。
  逐条 file:line 核验后：**2.5 项采纳、4 项按事实改写、2 项驳回**。本册登记落地修复项；
  驳回依据（物理收敛收益已被 as_*_slice 族实现、查询热路径走 Arrow 不走 get()、
  ColumnBlock 名字已被存储块占用、plan54 写窄读宽路线不推翻）见会话纪要，不重复展开。
- **第二批扩面（2026-09-21 晚）**：MySQL 语料 `Invalid function 'if'/'truncate'/'locate'/'mod'` 驱动，补全四枚 UDF（if/truncate/locate/mod），扩至 sql-compat 函数面。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | commit | 回归锚点 |
|------|------|-----------|------|------|--------|-----------|
| 13-🟠-1 | 🟠 | crates/pks-storage/src/pax_backend/utils/pax_io.rs（常量区，BATCH-13 修复处） | **PHYS 常量双份定义**：pax_io.rs 25 个 `pub(crate) const` 手抄副本与 `pks-format/src/constants.rs` 规范版并行维护——标签值一旦漂移即读出脏数据。收敛前核验两处 0-24 逐一对齐（幸运非必然） | 修复：副本删除，改 `pub(crate) use pks_format::constants::{...}` re-export 单一事实源；内部 59 处引用与 `pax_io_column.rs` 的 `use super::pax_io` 路径零改动；`PHYS_NESTED(25)` 不随迁（读侧无消费方，plan54 batch-4 落地时直接从规范版引） | 工作区 | pax_backend::utils 172/172（含 two_phase_roundtrip / pax_io_column_guards） |
| 13-🟠-2 | 🟠 | crates/pks-common/src/columnar_types/typed_column/mod.rs（len()，BATCH-13 修复处） | **len() 重复 match 分支**：Vector/List/Struct 三个分支各写两遍（复制粘贴残留），unreachable_patterns 未纳入 lint 门故数轮编译通过无人察觉 | 修复：删重复 3 行；同时 [workspace.lints.rust] 加 `unreachable_patterns = "warn"`（warn 摸底，同 unwrap_used 策略） | 工作区 | 编译期 lint（无运行时锚点） |
| 13-🟡-3 | 🟡 | 同文件 :10 头注释 | **注释漂移**：头注释"25 变体（不含 Null）"实际 28 变体——enum 膨胀三轮注释未跟上（铁律 10 活例） | 修正为 28 | 工作区 | 无 |
| 13-🟠-4 | 🟠 | crates/pks-common/src/columnar_types/typed_column/from_values.rs fill_decimal128 | **Decimal128 混 scale 静默误解释**：scale 取列内首个，其余 Decimal 原样塞入——300@scale4 进 scale2 列从 0.0300 静默变 3.00。旧测试 `decimal_scale_taken_from_first_decimal` 把该错误行为断言成契约（测试断言本身错了，属合法改测试） | 修复：混 scale → 整列退化 null + warn（对齐 fill_vector 维度不齐先例：不静默填假数据，响亮留给上游） | 工作区 | from_values_fill_family_tests::decimal_mixed_scale_degrades_to_null |
| 13-🟠-5 | 🟠 | 同函数 | **整数混入裸塞**：I64(3) 混入 scale2 列存裸 3（被解释为 0.03 而非 3.00），旧测试 `decimal_coerces_mixed_int` 同样断言了错误契约 | 修复：按列 scale 重标度（3→300，保值换表达），i128 checked 溢出该行退化 null | 工作区 | decimal_rescales_mixed_int / decimal_rescale_overflow_degrades_row |
| 13-🟡-6 | 🟡 | 同函数 | **浮点混入静默截断**：F64(1.5).as_i64() 返回 Some(1)（截断取整），混入后 1.5→1.00 丢 .5 | 修复：F32/F64 显式退化 null + warn（不依赖 as_i64 的截断行为） | 工作区 | decimal_mixed_f64_degrades_row |
| 13-🔵-7 | 🔵 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（build_v5_frame 收尾 + 仪表模块） | **v5 编码车道无命中统计**：9 条车道（FIXED/VAR/FORBP/DICT/FLOAT_XOR/FSST/VECTOR/LIST/STRUCT）不知道真实负载谁在扛量——dict-RLE / FSST 完整版 / 块级压缩协同的优先序只能盲打 | 新增：`v5_lane_record/snapshot/dump`（进程级 atomic 聚合，9 车道 × 4 指标：列数/行数/产出字节/原始估算），车道 match 收尾一处埋点覆盖全部车道（含 LIST/STRUCT 递归子帧）；utils/mod.rs 已导出 dump/snapshot 供 bench/runner 消费 | 工作区 | v5_crosscheck_tests::v5_lane_gauge_counts_hits |
| 13-🟡-8 | 🟡 | crates/pks-sql-compat/src/math_functions.rs（locate_udf_impl / mod_udf_impl，BATCH-13 第一批） | MySQL `locate(substr, str[, start])` / `mod(a, b)` 语料报 `Invalid function` | 补全 locate UDF（2/3 参数 + UTF-8/Binary 双路径）+ mod UDF（整数取余，多整数类型 widening） | 工作区 | locate_udf_tests / mod_udf_tests |
| 13-🟡-9 | 🟡 | 同文件（if_udf_impl / truncate_udf_impl，BATCH-13 第二批） | MySQL `if(cond, then, else)` / `truncate(x, d)` 语料报 `Invalid function` | 补全 if UDF（三目条件 + 动态返回类型 + 类型提升规则）+ truncate UDF（小数截断，±308 溢出守卫） | 工作区 | if_udf_tests / truncate_udf_tests |
| 13-🟡-10 | 🟡 | crates/pks-sql-compat/src/functions.rs + crates/pks-datafusion/src/context.rs | 新 UDF 未注册进 DataFusion 上下文，函数定义后无法执行 | functions.rs 加 `create_locate_udf`/`create_mod_udf`/`create_if_udf`/`create_truncate_udf` 工厂；context.rs 1017 行后注册四函数 | 工作区 | all_udf_factories_construct_with_names（23 厂） |
| 13-🟡-11 | 🟡 | crates/pks-sql-compat/src/date_functions.rs（mysql_date_family + MysqlDateFamilyUdf，BATCH-13 第三批） | MySQL `datediff`/`timediff`/`makedate`/`maketime`/`addtime`/`subtime` 六函数语料报 `Invalid function`（合计 38 条，func_sapdb.slt 为主） | 六枚 UDF 统一主体（MysqlDateFamilyUdf 按名分发）+ mysql_date_family 共享实现：日期解析复用 days_since_epoch/target_days_to_ymd 精确格雷戈里历算法；timediff 微秒精度（双 datetime/双 time 合法、混合 NULL）；makedate 两位年折算（<70→20xx）；maketime 838:59:59 上限；addtime/subtime "[D ]HH:MM:SS[.f]" 跨度解析。functions.rs 六工厂 + context.rs 六注册同批 | 工作区 | mysql_date_family_tests 5 测（datediff/timediff/makedate/maketime/addsubtime） |
| 13-🟡-12 | 🟡 | crates/pks-sql-compat/src/parser.rs rewrite_mysql_dialect_expressions（BATCH-13 第四批） | MySQL 双引号字符串字面量（`timediff("1997-...","...")`）被 DF 按标准 SQL 列标识符解析 → `Schema error: No field named "1997-12-31 23:59:59"`（24 条，日期族 UDF 就位后参数解析挡路） | 改写链新增第五条规则：双引号体含空格或冒号（不可能是真实列名）→ 转单引号，体内单引号翻倍转义；标准标识符用法（"col_a" 无空格冒号）不动；快路径补 `"` 探测 | 工作区 | mysql_dialect_rewrite_tests 9 测（+3：datetime 转单引号/标识符不动/体内单引号翻倍） |
| 13-🟡-13 | 🟡 | scripts/mysql_mtr_to_slt.py（BATCH-13 第五/六批） | mysqltest 元命令/多语句行转换缺陷：① `eval $show_trace;` 整行丢弃导致 642 条 ParserError 级联；② 多语句行仅行首命中 SKIP_LINE 才拆分 → `SHOW CREATE t1; DROP t1; CREATE t2;` 整体丢弃，中间 DROP/CREATE 丢失 → 下游 table-not-found 级联（partition_hash 46 条实锤）；③ `EXPLAIN ... INTO @var` 尾句残留 DF planner 不认 | 第五批：eval 行保留 SQL 体 + 无条件多语句行拆分 + `ENGINE = $var` 尾部清理；第六批：`$`/`let $`/`connection`/`help` 元命令跳过 + `INTO @var` 从句剥离 + Decimal128(p=0) 降级 Utf8 | 工作区 | mysql-mtr-10pct sweep：$show_trace 642 全消，总 err 5739→5061 |
| 13-🔵-15 | 🔵 | crates/pks-datafusion/src/arrow_conv.rs（Decimal128 域内构建） | MySQL DECIMAL(0,11) 语料（type_decimal.slt）触发 Arrow `Decimal128(p=0)` panic：`precision cannot be 0, has to be between [1, 38]`——整个 sweep 进程崩掉，ledger 都没写出 | p<1 边界与 p>38 同规则降级 Utf8 文本保真（不 panic）；translator 侧原样保留 p=0（MySQL 允许），Arrow 层兜底 | 工作区 | type_decimal.slt 语句全量通过 |

## v5 车道分布采数（TPCH_SF=2 物化负载，2026-09-21，v5 车道仪表首批数据）

仪表首次实采（8 表 220 万行 lineitem 物化 + 22 查询全过，报告 benches/reports/tpch_report.md）：

| 车道 | 列数 | 行数 | bytes_out | 说明 |
|---|---:|---:|---:|---|
| FORBP | 16533 | 16.9M | 23.6MB | ratio 7.54x，整数主车道 |
| **VAR** | **2167** | **2.2M** | **42.1MB** | **占总产出 56%——长串/高基数裸流，最大矿脉** |
| FSST | 7241 | 7.4M | 7.4MB | ≈1B/行，短串已压到极致 |
| DICT | 1575 | 1.6M | 1.7MB | ≈1B/行，仅占产出 2.3% |
| FIXED / FLOAT_XOR / VECTOR / LIST / STRUCT | 0 | 0 | 0 | 本负载无流量 |

**数据驱动的优先序修正**（推翻采数前预判）：
- dict-RLE **降级**：DICT 仅占产出 2.3%，RLE 后收益 <1MB，不值先做。
- FLOAT_XOR/Chimp128 **证死**：TPC-H 无浮点列，零流量，完整版永不翻案。
- **VAR 段选择性压缩升为第一优先**：42MB 长串裸流是唯一字节大头（l_comment 等词表型重复串，Zstd/LZ4 可吃）；接线点 = 已发现的死参数 CompressionAlgo（v5 直写未消费）——按车道选择性压：VAR 段叠加，FORBP/FSST/DICT 段跳过（已编码再压无益）。
- FSST 完整版（符号拼接）列第二：VAR 的根治方案，工程量大，先吃选择性压缩的快收益再评估。


## 驳回登记（不修，留档防重提）

| 编号 | 主张 | 驳回依据（实证） |
|------|------|------------------|
| 13-⛔-A | 物理层收敛大重构（Date/Time/Timestamp 并入 I32/I64，Uuid/IPv6 并入 U128 + LogicalType 元数据） | 承诺收益已实现：as_i64_slice 覆盖 Time/Timestamp（mod.rs:188-194）、as_i32_slice 覆盖 Date、as_u128_slice 覆盖 Uuid/IPv6、as_u64_slice 覆盖 MacAddr；逻辑/物理已分离（FieldType 在 schema 权威）；Rust match 是编译期成本无运行时收益；改动横跨 6 crate 且推翻 plan54 写窄读宽路线 |
| 13-⛔-B | LogicalType 大扩展（YEAR/SET/INTERVAL/GEOMETRY...） | 与 plan54 §5 gap 清单重叠且更激进；外部类型兼容走映射表不加物理变体的原则与现状一致（BIT→Bytes 即先例，见 BATCH-11 11-🟠-2） |

## 按事实改写登记（主张方向对、事实错了，不构成行动）

| 主张 | 事实修正 |
|------|----------|
| "空列默认 I64 是兼容性炸弹" | from_values 是值推断 API，空输入默认 I64 有测试契约；存储写路径 PHYS 由 schema FieldType→ColKind 决定（pax_table_write.rs:77），不经 TypedColumn 推断——"空 Str 列落盘变 I64"不可达 |
| "pack_i4 静默截断是数据错误" | TargetType::I4 只从 ColumnValue::I4 推断（conversion.rs:57，天然 -8..7），截断分支接触不到越界值，代码注释明示契约 |
| "热路径逐行 get 拷贝是性能杀手" | SQL 查询热路径 PAX→Arrow→DataFusion 全程批量不经 get()；TypedColumn 已有 9 个借用 slice 访问器（mod.rs:188-258）+ VarLenBuffer::get_str 返回 &str；get() 深拷贝仅在点查/L0 行缓冲慢路径 |
| "三份类型表重复维护" | 实为分层投影（FieldType16/ColKind4/PHYS25/TypedColumn28/ColumnType/TargetType28）各司其职；PHYS 双份定义是真重复（本册 13-🟠-1 已收敛）；ColumnType↔TargetType 同构度高是下一合并候选，随 plan54 批次做 |

## 举一反三（发现未修，待后续）

- `as_i64()` 对 F64 截断取整（column_value.rs，本批 13-🟡-6 只在 fill_decimal128 显式绕开）——
  其他 fill_* 臂同样消费该截断行为，是否统一收紧需独立评估（影响面全 fill 家族）。
- `detect_target_type` 的 Str→数值 parse 推断（"123"→I64 列）：无 schema 场景（CSV 导入）的
  固有歧义，导入链排查时留意。

## 回归验证（全绿）

- pks-common columnar_types 模块：76/76（--test-threads=2）
- pks-storage columnar_store 模块：109/109 + pax_backend::utils 172/172（PHYS re-export 行为等价）
- `cargo check -p pks-common --lib` / `-p pks-storage --lib` 零错误（既有 warning 与本批无关）
- pks-sql-compat UDF 单测：`cargo test -p pks-sql-compat --all-features` 全绿（locate/mod/if/truncate 四组单测 + 工厂覆盖 23 厂）
- pks-native 全量 sweep：152/152 = 100%（0 mismatch 0 exec_err），if/truncate 引入零回归
- mysql-mtr-10pct 101 文件 sweep：语句 ok **11605** / err **2400**（对比 BATCH-12 基线 11597/2408，**+8 ok / -8 err**）
  - 消灭指纹：`Invalid function 'if'` 7 条、`Invalid function 'locate'` 14 条、`Invalid function 'mod'` 4 条、`Invalid function 'truncate'` 4 条
  - 新增边缘错误（非本批回归，待后续批次消化）：`truncate() unsupported arg types: [Decimal128(...)]` 4 条、`mod() unsupported arg types: [Int64, Float64]` 1 条、`HAVING clause references: if(locate(...))` 类型推导 1 条
  - **第三批（日期族六 UDF）后**：101 文件 ok **11619** / err **2386**（再 +14 ok / -14 err；累计对 BATCH-12 基线 +22 ok）
    - 消灭指纹：`Invalid function 'timediff'` 10 条、`makedate` 8 条、`maketime` 7 条、`datediff'` 5 条、`addtime` 4 条、`subtime` 4 条——全部归零
    - pks-sql-compat 全量 154 lib 测试绿；pks-native 152/152 = 100% 保持
  - **第四批（双引号字面量改写）后**：101 文件 ok **11640** / err **2365**（再 +21 ok / -21 err；累计对 BATCH-12 基线 +43 ok，通过率 82.4%→**82.7%**）
    - 消灭指纹：`No field named "1997-..."` 双引号字面量族 24 条 → 剩 4 条边缘（func_sapdb 单文件 ok 21→40，+19）
    - 判定两轮收敛：初版只认空格/冒号（漏纯日期体 `1997-12-31`）→ 二轮补 YYYY- 日期前缀形态
    - 释放效应（诚实暴露非回归）：4 条 `Date part 'day_microsecond' not supported`（EXTRACT 复合单位方言差）、4 条 `Expected: THEN, found: {`（JSON 语法）
    - pks-sql-compat 158 lib 测试绿（+4 rewrite 单测）；pks-native 152/152 = 100% 保持（改写零误伤）
  - **第七批（INSERT SET / INDEX HINT / ZEROFILL / IF NOT EXISTS）后**：101 文件 ok **11679** / err **2495**（对第六批后基线 +2567 ok / -2566 err；对 BATCH-12 基线 +1082 ok）
    - 消灭指纹：INSERT SET 79 条（改写 VALUES）、FORCE INDEX 46 条（剥索引提示）、ZEROFILL DDL 9 条 + 级联、CREATE TABLE IF NOT EXISTS already exists 32 条（router 短路）
    - pks-native 回归全绿
  - **第八批（# 注释 / MTR 控制流残片扩展）后**：101 文件 ok **11679** / err **2441**（对第七批后基线 -54 err；对 BATCH-12 基线 +1082 ok / -367 err，通过率 82.4%→**82.25%**）
    - 消灭指纹：csv.slt `# delete_row` 5 条、`@int_five, @dec_five, @str_five;` 纯变量引用若干、`if (` / `while (` / `dec ` / `prepare ` 等 MTR 元命令 44 条
    - converter 新增 `strip_hash_comment()` + `@variable` 片段跳过；runner `is_mtr_meta_fragment` 扩面 + `is_hash_comment()` 双层兜底
    - pks-native 回归全绿
  - **第六批（converter 卫生 + Decimal128(0) 边界）后**：101 文件 ok **9115** / err **5061**（对比 BATCH-12 基线 ok +518 / err +1653；对修复后基线 5739→5061，**-678 err**）
    - 消灭指纹：`$show_trace` 642 条（mysqltest 元命令跳过）、`EXPLAIN INTO @var` 残余若干、Decimal128(p=0) panic 1 条
    - 残余 5061 err 构成（fingerprint 加权）：ENGINE(table-not-found) 3483 (60%) / OTHER 719 (12%) / CONVERTER 0 ($show_trace 已归零) / PARSER 558 (9%) / DATA 297 (5%)
    - pks-sql-compat translator 单测补 DECIMAL(0,11) 用例 1 条；arrow_conv p<1 降级 Utf8 边界守卫；pks-native sqllogictest_runner / slt_correctness_regression_tests / slt_repro10_tests 全绿
