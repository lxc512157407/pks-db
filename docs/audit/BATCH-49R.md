# BATCH-49R：工作区全量代码评审处置轮（夜间端到端 review + 四轮攻坚）

> 2026-09-25 夜 ~ 09-26 午后。对当时工作区（BATCH-41~48 + 性能二十六~
> 三十期，32 改 + 15 新文件，净增 ~6700 行）按顶级开源标准做端到端 code
> review，处置全部发现。编号说明：本册原写为 BATCH-49，同日被 B48 残余
> 窗口攻坚（幽灵行 uid backfill 真凶）占用该号并已 staged——本评审轮
> 改名 49R（R = review），内容不受影响。
> 评审口径：`--ignore-all-space` 消 CRLF 噪声后逐行精读 + 涉声明的源码
> 交叉核验 + 语料端到端对拍。

## 一、评审发现 → 修复（14 项全部落地，验证绿）

| 编号 | 级别 | 发现 | 处置 | 验证 |
|:---|:---|:---|:---|:---|
| 49R-🔴-1 | P1 | `mysql_type_bridge` IS TRUE/FALSE 四变体 NULL 语义错：`IS NOT TRUE/FALSE` 裸比较改写在 WHERE 面错丢 NULL 行（MySQL：`NULL IS NOT TRUE`=true 恒保留）；头注释把错误当设计写 | 四变体重写为 NULL 安全构造（`IS NOT TRUE`→`(col=0) OR (col IS NULL)` 等）+ 注释勘误 | 单测钉死 |
| 49R-🔴-2 | P1 | BIT 算术桥接**三层无效**（详见二节根因实录）：原版规则挂错阶段 + cast 链不可行 + 值语义声明不实 | **双层架构**重做（二节）；四文件 `Cannot coerce arithmetic Binary+Int64` **68 → 0** | 六轮对拍（三节）+ 单测 |
| 49R-🔴-9 | P1 | **REPEAT 无界分配崩溃**（HEAD 既有）：`REPEAT(0125, 2e8)` 的 `String::with_capacity(len*n)` 无上限/溢出检查 → 1.2e17 字节分配失败 → 进程 abort（嵌套放大：6e8×2e8），挡 tidb issues.slt 整文件——DoS 级 | 对齐 MySQL max_allowed_packet：超 64MiB 报 Execution 错（SLT expected 本就是 Error）+ `checked_mul` | 单测绿；issues.slt 全文件复跑 EXIT=0 不再崩 |
| 49R-🔴-10 | P1 | 文本桥**列作用域**缺陷（上帝视角自审抓出）：bytes_cols 全库并集——同文件内 Bytes 列与 Int64 列同名时，后者合法算术被误桥成 NULL——**静默错值不报错**，SLT ok 块无值断言炸不出 | 同名冲突列整名跳过（无法消歧时不桥） | 回归测试钉死（冲突列零动作 + 无冲突列不受牵连） |
| 49R-🟠-3 | P2 | b44 探针零值断言（纯 eprintln 常绿，虚假覆盖） | P1~P6 六形态按三值逻辑补断言 | 全绿——引擎语义确认正确 |
| 49R-🟠-4 | P2 | slt_ext 事务壳吞吐对全语料生效（pg/mtr 的 BEGIN/ROLLBACK 是行为断言面，被洗白成 ok） | 独立 `is_txn_shell` + 仅 DuckDB 语料根门控 + `txn_shell_swallowed` 独立计数 | duckdb 实测计数=1 落账 |
| 49R-🟠-5 | P2 | `pax_stream` cluster_rows 全表行内存无防御（大 SF bulk 物化直接 OOM） | 行数上限（默认 10M，`PKS_CLUSTER_BUFFER_MAX_ROWS` 可调，OnceLock 缓存），超限报错优于 OOM | #[serial] 单测绿 |
| 49R-🟠-11 | P2 | `bin()` 仅标量且多值 concat 单串（错误语义双错，445/451 实锤） | 逐行重写（数组→StringArray 逐行、NULL 传播） | 单测绿；语料 445/451 消错 |
| 49R-🟠-13 | P2 | **重复投影名**（448 + parser_precedence 9 条同根因）：MySQL 允许重复别名/同推导名并列，DF `validate_unique_names`（SqlToRel 构造 Projection，规则层不可达）拒绝 | `dedup_projection_names` 文本层窄修：括号/引号感知 + 规范化 key，**仅第 2+ 次出现项**改名；零重复原样返回——只救不破 | 单测 6 断言；五文件语料 `unique expression` 残余 **0**（10 条全消） |
| 49R-🟠-14 | P3 | duckdb `statement ok con1` 连接标签被 sqllogictest parser 当 retry 配置报错 → 整文件 0 记录 → 守卫 panic | `strip_conn_label` 剥记录头尾 `con\d+`（防误剥双条件） | 单测绿；transactions.test 从 panic 变 RUN 成功 |
| 49R-🟠-15 | P2 | **Boolean XOR**：MySQL XOR 是布尔运算，DF BitXor 只认整数——"Cannot infer common type for bitwise operation Boolean BIT_XOR Boolean" ×39（五文件最大族） | `rewrite_boolean_xor`：恒等式改写 `((a) AND (NOT (b))) OR ((NOT (a)) AND (b))`（三值逻辑等价、递归消解嵌套、词边界防误伤），挂 `rewrite_mysql_dialect_expressions` 尾（type_coercion 在规则层前拒绝——文本层唯一挂点） | 单测 4 项绿；语料 Boolean BIT_XOR 残余 **0** |
| 49R-🟠-16 | P3 | 链式 hex 位运算孤儿段：`0xF0 | 0x0F | 0x55` 第三段前缀是 `)` 不匹配 ⑤ 算术紧邻形态 → `Int64 | Binary` ×30 | 文本桥 ⑥' 兜底：未被 ⑤ 消化的 `0xHEX` 统一 CONV 化（0x 整数字面量任何位置语义唯一，替换不破坏语义） | bridge 12/12 绿；语料消错 |
| 49R-🟠-17 | P2 | **Bytes 字节串位运算**（varbinary 100/103/106/190-196/202/229-262 九语句）：MySQL VARBINARY 的 & \| ^ 按字节运算产 VARBINARY（数值化反而错）；DF 位运算不认 Bytes/Utf8 操作数 | ① `bytes_bitop` UDF（hex 串对、左补零对齐、NULL 传播、op 0/1/2）；② 文本桥 ③ atom 对规则（列/hex/位串/NULL 四类 atom，[|^&]）；③ 语句级 FROM 消歧升级（同文件 a 列双型——varbinary t1 先 VARBINARY 后 BIGINT 重建，全库消歧过保守漏桥）；④ ⑥'' 字符串数值位运算四形态 CAST 化（`'12'\|X`/`\d\|'12'`/CAST char 侧/移位 <<>>） | bridge 单测 20/20 + varbinary 复现测试 2 项 + 线7 DF 执行复现；**五文件语料 bitwise 残余 0** |
| 49R-🟠-18 | P2 | **CTAS 列型保真**（type_bit 259/268/340 根病）：`create table t1 select * from t2` 的 arrow→FieldType 映射缺 Binary 臂，Bytes 列落 `_ => String` 兜底 | router.rs `arrow_type_to_field_type` 补 `Binary/LargeBinary/BinaryView/FixedSizeBinary → Bytes` 臂（与 arrow_conv/schema.rs:115 对齐） | 语料 CTAS 3 条消错（ Utf8+Int64 残余 0） |

| 49R-🟡-6 | P3 | `from_days` 的 `as i32` 静默截断（极端 n 产错日期非 NULL） | `i32::try_from().ok()?` 域守卫 | 单测绿（MySQL 文档基准） |
| 49R-🟡-7 | P3 | date_functions 行粘连（Edit 吞换行已知翻车模式） | 拆行 | 编译绿 |
| 49R-🟡-8 | P3 | router BATCH-45 注释陈述已被 B47 证伪的机制当事实 | 注释勘误 | — |
| 49R-🟠-12 | P3 | `0b[01]+` 二进制整数字面量 sqlparser 不认（769 ParserError） | 文本桥 ⑥ 规则：无条件转十进制 | bridge 12/12 绿；语料消错 |

## 二、49R-🔴-2 根因实录：BIT 算术桥为什么修了三层才通

对拍驱动（worktree + 独立 target，绕开主仓同事 WIP 编译断裂），三层依次揭出：

1. **OptimizerRule 挂载位错**（BATCH-43 原版）：`Cannot coerce arithmetic`
   出自 analyzer 的 type_coercion——发生在所有 optimizer 规则之前。
2. **AnalyzerRule 上链仍零触发**：规则在链上（dump 实证）但
   `create_logical_plan("select a+0 from t1")` 直接 Err——**炸点在 SqlToRel
   构造 Projection 求输出类型**（`Expr::get_type` → `BinaryTypeCoercion`），
   analyzer 从未见到该 plan。规则层任何形态不可达。
3. **正确架构 = 双层**：
   - **文本层**（`PksSessionContext::sql` rewrite 链**链首**）：
     `rewrite_bit_arith_text_sql` 五形态窄匹配——①Bytes 列 op 数字（含
     比较符/函数参数位/词边界）→`BIN_TO_NUM(CAST(col AS TEXT))`；②原始
     `b'位串'`（挂链位串改写前——`b'101'+0`=5 与常量 `'101'+0`=101 同形
     异义，前缀唯一区分）；④`X'hex'`/⑤`0xHEX`（含双边位或）→
     `CAST(CONV('h',16,10) AS BIGINT)`；⑥`0b` 前缀→十进制。字符串字面量
     挖洞保护（常量内形态零动作）。
   - **规则层**（AnalyzerRule 插 type_coercion 前）：数值列 IS TRUE/FALSE
     + LIKE 数值左操作数（SqlToRel 不求算术类型，到得了 analyzer）。
   - 值语义：`BIN_TO_NUM`（Oracle 同名，基数 2 位串，b''=0）双面共用；
     另勘误原版两处不实声明（"小端整数"实为 ASCII 位串文本；arrow 56
     `(Binary,_)` 臂无数值 cast，旧 `CAST AS BIGINT` 自身即 plan_err）。

## 三、端到端验证

SLT 实跑（`--test-threads=1`）十余轮对拍收敛：`Cannot coerce arithmetic
Binary+Int64` 68 → 8 → **0**；主仓九文件终验 EXIT=0。五文件 stmt_error
134 → **93**（六轮累计；Boolean BIT_XOR 39 全消、hex 兜底 30 全消、
**bitwise 立项面 9 条全消、CTAS 立项面 3 条全消**）。登记立项两项全部
处置完毕（见一节 49R-🟠-17/18），无遗留活茬。IS TRUE/FALSE 目标面（含 tidb
`(col%col) IS FALSE`、`GREATEST(...) IS TRUE`）错误台账零出现。
单测总计：bridge 12 + 冲突消歧 1 + repeat 4 + from_days 1 + cluster 1 +
b44 六断言 + dedup 6 断言 + conn_label 2 断言 + slt_ext 12——全绿
（主仓最终形态）。
验证场说明：worktree（HEAD b1497361 + 修复文件 + 工作区 pax_query.rs——
HEAD 版在 executor 无 payload_formats 集下断裂，同事 cfg 门修复在工作区
未提交）+ 独立 target；主仓同事 WIP 全天滚动断链（read_csv/backend_delta/
manager_init/distributed/translator_filters/pax_table/agg_result 多波），
验证抢空窗完成。

## 四、上帝视角自审（交付后追加）

- 抓出 49R-🔴-10（列作用域静默错值）并修复——"修订者是最大新 bug 源"实证。
- REPEAT 数组路径逐行核验（物化→repeat_of，守卫全覆盖）；崩溃量级数学
  闭环（嵌套放大）；duckdb 门控实测；19 项主仓单测重跑。
- 自踩自纠两例：Edit 吞章节标题（当场发现）；0b 正则 raw-string 引号
  提前终止（编译器即抓）。

## 五、归属判定（第三轮，防"评审修复引入回归"误判）

- 682 EXPLAIN 错 = 上游连环（表状态漂移成 t1.f1，桥前更早炸）；
- 259/268/340 CTAS：错误形态 Binary+Int64 → **Utf8+Int64** 恰证明桥正常
  （根病 = CTAS 复制时 Bytes→String 列型丢失）；
- 406/409/412 = MySQL 宽松 group by 方言差 + sum(Bytes) 签名面。
均非评审修复引入。

## 六、登记立项（剩余两项）

两项原立项均已处置（49R-🟠-17 bytes_bitop 全链 / 49R-🟠-18 CTAS Binary
臂），语料验证清零——**无遗留立项项**。残余 93 条 stmt_error 全部为
非 coerce/bitwise 族（方言面：CALL/PROCEDURE/ALTER、DSQP 表冲突、
引擎未实现特性等独立域），不在本册范围。

## 七、核验为正确、无需动的项（防重复怀疑）

BATCH-45 失败路径缓存失效修复本体 + b45/b47 原子性契约断言；归档测试
改动合规（matview Insert 幂等与源码一致；aeris B121 源码先演进测试追平）；
Cargo.lock serde 边 = 前次提交漏更顺带补齐；nightly_watch 裸 exit 修复 +
fuzz_env setup 真实存在；存储 perf 三刀语义不变性成立。

## 八、变更清单（全部 Edit 叠加，无 reset；主仓文件）

- `crates/pks-datafusion/src/mysql_type_bridge.rs`（重写：双层架构 +
  dedup_projection_names + 文本桥五形态 + 单测 12 项）
- `crates/pks-datafusion/src/context.rs`（AnalyzerRule 插位/文本桥链首
  挂载×2/dedup 挂载×2/bin_to_num 注册/rewrite_bit_arith_text 冲突消歧）
- `crates/pks-datafusion/src/router.rs`（BATCH-45 注释勘误 + b44 六断言）
- `crates/pks-sql-compat/src/math_functions.rs`（REPEAT 上限 + bin 逐行）
- `crates/pks-sql-compat/src/date_functions.rs`（行粘连 + from_days 域守卫）
- `crates/pks-sql-compat/src/parser.rs`（第五轮：rewrite_boolean_xor 布尔
  XOR 恒等式改写 + 三辅助扫描函数 + 单测 4 项）
- `crates/pks-storage/src/pax_backend/utils/pax_stream.rs`（cluster 上限）
- `tests/slt_ext/mod.rs`（事务壳门控 + con1 剥离 + 单测）
- 第六轮追加：mysql_type_bridge.rs（bytes_bitop UDF + ③ atom 对 + ⑥'' 四
  形态 CAST 化 + 语句级 FROM 消歧 + 复现测试 3 项）、context.rs（语句级
  列集收集 + all_disambiguated 回退）、router.rs（CTAS Binary 臂）
- `tests/slt_corpus_runner.rs`（txn_shell 计数接线）

## 九、与同号 BATCH-49（B48 幽灵行攻坚）的关系

两册独立：49R 是评审处置轮（本册）；BATCH-49 是 B48 残余窗口的幽灵行
真凶攻坚（uid backfill 异步任务，调用栈铁证）。49R 五章登记的 B48 探针
残留（insert.rs/backend_helpers.rs）在 49 收口后可按 BATCH-15 先例清理。
