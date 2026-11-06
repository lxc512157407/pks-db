# BATCH-147：pks-sql-compat 四测连续红（jsonb_set 构造 / range null 边界 / numeric 尾零）——夜巡发现，产品语义回归立案

> 2026-11-02。起因：夜巡连续两晚（10-31 夜、11-01 晨补位窗）捕获 `pks-sql-compat`
> 测试任务 exit 101，红面从 3 测扩大到 4 测。经查红测所在源文件**工作区干净**
> （无 WIP 改动，最近提交 = 10-29 `0bc8d1ad7` plan71 〇八），红出在**已提交代码**上，
> 排除"同事 WIP 编译中间态"定性，按产品语义回归立案。本批只登记与定位，源码修复
> 走交互轮。

## 一、四测清单与证据锚点

| # | 测试（全路径） | 所在文件 | 首红 | 断言差异（log 实录） |
|:--|:--|:--|:--|:--|
| 1 | `jsonb_functions::plan62_jsonb_set_tests::jsonb_set_create_append` | `crates/pks-sql-compat/src/jsonb_functions.rs` | 10-30 夜 | `left: Some("{\"d\": {\"1\": {\"1\": 2}}}")` ≠ 期望（嵌套 create+append 路径构造结果错） |
| 2 | `jsonb_functions::batch_j_tests::set_deep_path_anchored` | 同上 | 10-30 夜 | 深路径 anchored 语义断言红 |
| 3 | `math_functions::range_constructors::tests::null_bound_yields_null` | `crates/pks-sql-compat/src/math_functions/range_constructors.rs` | 10-30 夜 | null 边界应产生 null 的构造断言红 |
| 4 | `math_functions::range_constructors::tests::numeric_strips_trailing_zero` | 同上 | 11-01 晨（红面扩大） | numeric 构造去尾零断言红 |

夜巡 log 锚点：`benches/reports/task_logs/pks-sql-compat_20261030_192511.log`、
`pks-sql-compat_20261101_095515.log`（三测→四测扩大的两份实录）。

## 二、定性依据（为什么不是环境/WIP）

1. 两晚 exit 101 均为**测试断言红**（`assertion left == right failed`），非编译失败
   （10-28 前的 101 是 E0433 编译连坐，性质不同，已分开记账）；
2. 红测源文件 `git status` 干净、HEAD 上最近提交为 10-29 plan71 系——红可稳定复现于
   已提交代码；
3. 红面在扩大（3→4，新增的正是同文件 range_constructors 的姊妹测），指向 plan71
   range/数值语义改造的回归面，而非孤立 flake。

## 三、嫌疑域（供修复轮定位，未验证）

- #1/#2：`jsonb_functions.rs` 的 `jsonb_set` create/append 与 deep-path anchored
  改写（plan62 域，嵌套路径构造返回了错误层级：`{"d":{"1":{"1":2}}}` 疑少一层包裹）；
- #3/#4：`range_constructors.rs` 与 plan71 〇八（`0bc8d1ad7` 整值浮点边界）同期——
  null bound→null、numeric 去尾零两处构造语义可能被整数化改写波及。

## 四、处置

- 夜巡继续跟踪（连续计数以本批为基线：第 2 晚）；
- 源码修复+回归测试归交互轮；修复后本批更新收口行。

## 五、收口（2026-11-06 交互轮，全绿）

> **首要更正**：立案时"四测断言红"的定性**不成立**——11-02~11-05 期间
> HEAD 的 pks-sql-compat 测试目标根本编不过（jsonpath_functions.rs 测试模块
> 裸引 datafusion 未挂门，10-24 plan70 提交引入，无 feature 构建下 E0433 ×11；
> 夜巡 exit 101 的直接原因就是它）。修复 cfg 门控后才能验出真实红面。

- **#0（新登记即修）**：jsonpath_functions.rs `#[cfg(all(test, feature =
  "datafusion-integration"))]` 门控补齐（照同文件 udf_impl 先例）——裸
  `cargo test -p pks-sql-compat` 编译恢复绿（13 天无人认领的编译红）。
- **#3（null bound）**：**真源码回归**。plan71 解锁⑩把 cast 路径的
  "null→无穷界"语义波及裸构造器（`select int4range(null,4)` PG 真值 =
  NULL 传播）。修复：eval_range 恢复 null 传播；cast/multirange 路径不动
  （multirangetypes.slt 全量回归通过）。
- **#4（尾零）**：**真源码回归**。plan71 ㉑（0bc8d1ad7）`{:?}` 保 `.0` 是
  差集运算结果的渲染语义（`[1.1,2.0)`），构造器 PG 真值是 numeric 归一
  去尾零（`numrange(1.0,4.0)`→`[1,4)`）。修复：构造器路径 Num 域
  normalize_num_bound 剥尾零；差集路径不动（rangetypes.slt 回归通过）。
- **#1/#2（jsonb_set）**：**测试断言错，源码无回归**。两断言把两段
  `{d,1}`/三段 `{d,1,0}` 的语义搞混且自造期望值：#1 按 PG 语义模型
  （jsonb.slt:3582 锚）数字段在对象上按 key 访问、路径尽头整体替换——
  实现原样正确，断言改为 `{"1":{"1":2}}`；#2 `{d,1,0}` 的 0 号下标在
  `[2,3]` **界内**（PG=替换，:3582 同构），原断言"越界原样"错——界内
  替换 `[9,3]` + 补 `{d,1,5}` 正越界尾插锚（jsonb.slt:3711 `{b,33}`
  同构）。**修测试不违纪律**：断言与 PG 锚冲突时，锚为准。
- **顺手清偿（同一全量跑出、立案外）**：
  - range_text_cmp 归一红：`[3,]`/`[3,)` 判不等——parse 空界强制
    无穷恒开（与渲染端"空界恒开括号"一致）；
  - translator×3（is_set Debug 快照 ×2 + 未知 Custom 报错断言）：BATCH-68
    加字段/plan71⑱ 兜底 String 均为有意变更，测试期望过时，同步；
  - ddl unmapped_type：契约已由 plan71⑱ 有意取代（未知 Custom→String
    可建表），改锚新契约 + 语法错误继续锚"响亮报错"；
  - ceiling power×2：**测试助手 invoke0 硬编 return_field=Utf8**，DF
    内部断言与实际 Float64 冲突——助手改为按 `return_type` 动态填。
- **终态**：双 feature 全量 **786 绿/0 红**；无 feature 构建绿；
  multirangetypes/rangetypes SLT 语料回归通过。剩余风险：无——
  红面 100% 清偿，且全部给出 PG 锚或有意变更的证据链。
