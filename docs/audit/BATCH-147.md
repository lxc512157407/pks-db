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
