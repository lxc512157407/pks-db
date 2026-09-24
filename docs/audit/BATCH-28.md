# BATCH-28 审计登记册（P1 收割 + P0 双修首批——从简到难第十八批，2026-09-22）

- 基线 commit: 工作区（B27 立项队列开工，接续 BATCH-27 矿脉图）
- 触发: 用户裁决"按 B27 整理从简到难开始；最难啃的放最后，自有 runner 时考虑在哪消化"。
- 执行顺序: P1 便宜活（转换/UDF）→ P0 TIME 类型对齐 → P0 JOIN → P0 超范围 INSERT（最难，
  未竟——环境挂死阻断，挂账）。

## 落地清单

| 编号 | 定级 | 根因 | 修复 | 落点 | 状态 |
|---|---|---|---|---|---|
| 28-🟡-1 | 🟡 | `_utf16`/`_utf16le`/`_utf32` 前缀漏剥（B15/B16 字符集清单不含，regular_expressions_func 25 条 Prefixed AST） | 两条前缀正则清单补全（hex 形态 + 字面量形态） | scripts/mysql_mtr_to_slt.py（_CHARSET_PREFIX_HEX_RE / _CHARSET_PREFIX_LIT_RE） | ✅ self-test 41/41 |
| 28-🟠-2 | 🟠 | **转换器 SPATIAL 前缀误吃建表体**：`SPATIAL` 前缀匹配表名 `spatial_data`，内联索引剥除器把建表列清单整段吃掉留残句 `CREATE TABLE;`（etag.slt:146 实锤——mysql-mtr-slt 原语料完好，10pct 版被吃） | 前缀词加 `\b` 词尾边界（裸 FULLTEXT/SPATIAL 令牌形态同补） | mysql_mtr_to_slt.py `_INLINE_INDEX_RE` | ✅ 4 形态验证 + 41/41 |
| 28-🟡-3 | 🟡 | `secondary_engine RAPID` 表选项漏剥（HeatWave 专有，etag.slt 建表 ParserError） | _TABLE_OPT 补双形态（带 = 与裸值） | mysql_mtr_to_slt.py | ✅ |
| 28-🟠-4 | 🟠 | ETAG 函数缺（HeatWave 列指纹，25 条 Invalid function） | `etag_udf`：FNV-1a 64 确定性哈希，参数文本化逐参折叠；NULL 传播；**零参保持报错**（语料 statement error 块锚定）；Unsupported 类型 NotImplemented 诚实报错（GEOMETRY/BLOB 列侧 Bytes 类型已映射 hex 折叠） | math_functions.rs + functions.rs 工厂 + context.rs 注册 | ✅ compat 212/212 |
| 28-🟡-5 | 🟡 | LIKE_RANGE_MIN/MAX 缺（ctype_like_range 视图体引用 → 25 条建视图失败级联） | `like_range_min/max_udf`：MySQL my_wildcmp 口径——min 通配处截断补 0x00，max `_` 补 0xFF 续推、`%` 截断补 0xFF，反斜杠转义字面取，出参 Binary（HEX 渲染） | 同上三件套 | ✅ 单测 4 条（**一处测试期望笔误当场纠正**：`a_c` max 上界是 `a\xff c\xff` 非全 0xFF——产品代码对测试错，按铁律改断言） |
| 28-🔴-6 | 🔴 | **TIME 字面量 unit 不一致（27-🔴-1 清偿第一半）**：DF sqltorel 把 `TIME'..'` 硬编码 Time64(ns)（datafusion-sql planner.rs:790 实锤），PKS TIME 列是 µs（plan54 D2 / arrow_conv.rs:41）→ 比较/IN 全报 type_coercion 错（range_types 11 条） | 读路径改写 `TIME'x'` → `arrow_cast('x', 'Time64(Microsecond)')`（DF 内置，显式 µs 精确对齐）；**写路径不改写**（DSQP TypedString 按列 FieldType 转换本已正确，改写反而降级）；转换器侧 `CAST(x AS TIME)` 同款改写（DF 无 TIME(p) 精度分支，TIME(6) 此路不通实证） | parser.rs（rewrite_mysql_dialect_expressions ⓪ 分支 + 写路径守卫）+ mysql_mtr_to_slt.py（_CAST_AS_TIME_RE） | ✅ 单测 3 形态（读改/写不改/字符串体不误伤）+ compat 212/212；**引擎端到端验证挂账**（见环境注记） |
| 28-🟠-7 | 🟠 | JOIN 链无 ON 节点 21 条（B25 嵌套化方向的**证伪与重定向**） | 探针矩阵 10 针（A~M）实证：①DF 拒绝的是"链上存在无 ON 的 JOIN 节点"本身（G/H 证伪 B25 嵌套方向——嵌套后仍空条件/A 嵌套化反变列解析错）；②`ON TRUE` DF 接受且语义=MySQL 无 ON JOIN（交叉保左，I/J 实证）。转换器规则：`_ADD_ON_TRUE_RE` 前瞻感知（表名后随 JOIN/WHERE/;/) 才补，带 ON 零误伤；嵌套括号表目标支持（K 形态） | mysql_mtr_to_slt.py | ✅ 五形态矩阵 + 41/41；**引擎端到端验证挂账** |
| 28-🔴-8 | 🔴 | 超范围数值 INSERT 静默 NULL 化（27-🔴-2，round.slt 32 条） | 未竟——静态链路已追至三处候选点（extract_expr_value `_ => Ok(None)` → unwrap_or(null)；insert.rs NOT NULL 校验只查显式 NULL 不查超范围；json_to_column_value 超范围 Number 落 Null），探针 `examples/diag_out_of_range_insert.rs` 已写好待环境恢复跑 | — | ⏸ 挂账（环境） |

## 过程注记

### 环境挂死观测（本批阻断主因，跨文件状态泄漏第 5 次观测）

- 探针 K/L/M 轮次：diag_join_nested.exe 挂死（CPU 20s 零增长），**哨兵 I 形态（此前完整
  通过）复挂 + 同事两个测试进程（pks_datafusion/pks_resp lib test）同 CPU 零** = 环境
  性挂死坐实，非 K 形态问题。同事进程全退后哨兵仍挂（probe_i3 exit 124）。
- 规律性上升：group_min_max 全量挂死（B25/26 3/3 次 38/101 位）→ 本批单进程探针挂死。
  **建议升级为正式立项**：sweep/探针共享 DB 的隔离机制排查（每次观测都记录在案）。
  **→ 已立项 plan57（2026-09-24，docs/plans/plan57-sweep-isolation.md，本条为第 2 次催办）**。
  **→ plan57 终裁（同日 v1.6）**：soak38 证伪进程内累积；"共享 DB 隔离"原始措辞
  亦证伪（每文件新建 DB）。B28 时段的哨兵复挂 + 同事进程同症状 = 机器级
  内存挤压窗口（与用户级 AGENTS 内存纪律记载的同事任务扩张模式吻合），
  非代码缺陷。
- 影响面：B28 六项的**引擎端到端验证**全部挂账（编译单测全绿但未经真实引擎跑批）；
  101 文件全量跑批 + 双回归未跑——环境恢复后第一件事。

### 方法论沉淀

1. **探针矩阵法**（B28-5 核心）：同一错误 10 个改写形态背靠背对照，2 针证伪旧方向
   （B25 嵌套化对 3-JOIN 链无效）、2 针定新方向（ON TRUE）。比读源码猜语义快一个量级。
2. **转换器 bug 的对照定位**（B28-2）：两个版本语料同位置 diff（mysql-mtr-slt vs
   10pct）+ 逐正则二分，5 分钟钉死误吃规则——`git diff` 语料不如 diff 语料。
3. **写/读路径分离守卫**（B28-6）：同一字面量形态在两条路径的正确处理不同（DSQP
   TypedString 按列转换 vs DF 硬编码类型），改写规则必须声明路径作用域。
4. heredoc 大段写入再次截断（B13 教训重演，210 行断在 assert 中间）——已回滚改 Edit，
   **铁律维持：Rust/大段代码禁 heredoc**。

## 回归验证（终验补账，2026-09-23 环境恢复后）

- 环境挂死恢复（哨兵探针复跑 OK）→ 挂账项全部补跑：
- **101 文件全量（target/slt-ledger-b28/）**：**12775 ok / 1049 err = 91.8%**
  （B26 基线 12679/1145 = 91.1%，**+0.7pp / err -96**）。域迁移对拍（矿脉图脚本）：
  - join条件空 **21→0（域消失）**；etag函数族 24→10；LIKE_RANGE 视图级联随缺表级联 82→49；
    _utf16 33→1；Time64 7→3；non-nullable 32→24（round.slt 收编，preload/myisam 残余另案）
  - 释放效应（诚实显形）：DF 常量折叠 cast 81→113（_utf16 剥掉后正则面 cast 错误入账）、
    ParserError 121→131
- **B25 嵌套化停用**（补跑探针 K 实证嵌套括号内 ON 引用外层表列报 No field——
  嵌套制造的 ON 作用域问题比它治的更多）→ A 簇改走 ON TRUE 的 J 形态；
  self-test 两处旧期望按新契约更新，41/41
- **27-🔴-2 清偿**：I64 列字符串数字矫正（F64 先例同款，MySQL ROUND 半远离零），
  探针 7 形态全过（SELECT 恢复 6 行，non-nullable 崩溃消灭）+ 单测
  `insert_row_i64_string_numeric_coercion` 固化；pax_table 122/122 + pax_backend 568/568；
  tinyint 真宽度截断挂账（宽度信息 FieldType 已丢，属 MySQL 兼容层立项）
- **pks-native sweep：145q / 122 pass / 23 mismatch——归因闭环（2026-09-23 补验 +
  BATCH-30 轮复验更新）**：干净单进程探针（`examples/diag_projection_probe.rs`：
  types_t/users/hetero_probe 全套症状 SQL）**全部正确**（投影裁剪 ✓、COUNT 3,3,3,3 ✓、
  负数过滤 ✓）→ **引擎主路径无罪**；BATCH-30 轮同 sweep **152/152 = 100% 全绿、
  23 mismatch 未复现**（分母并扩到 152）——**非确定性坐实**：跨文件状态泄漏第 6 次
  观测（B20/24/25/26 家族）或本轮撞上同事读侧 WIP 中间态编译产物。跨文件状态泄漏
  立项证据链再 +1
- sqlite select1：**659/1000 逐项持平基线（659 pass / 1 mismatch / 340 exec_err），零回归**
- compat 212/212；runner 19/19；check 零错误
