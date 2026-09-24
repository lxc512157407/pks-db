# BATCH-26 审计登记册（information_schema 开启——DF 配置一行修复 51 条，2026-09-22 深夜）

- 基线 commit: 工作区（plan55 外部语料战役线第十六批，接续 BATCH-25）
- 触发: 收尾盘点推荐引擎立项第一项 information_schema 扩展列。摸底后发现
  根因比预想浅——不是"扩展列缺"，是 **information_schema 整个没注册**：
  `SELECT ... FROM information_schema.tables` 报
  `table 'datafusion.information_schema.tables' not found`（51 条）。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|---|---|---|---|---|---|
| 26-🟠-1 | 🟠 | crates/pks-datafusion/src/context.rs（new/new_with_runtime 两处 config） | information_schema 虚拟表全 not found（51 条：comment_column2 15 / partition_column 9 / partition_datatype 6 / dd_collation 4 / skip_grants 3…）——DF `information_schema` 配置**默认 false**（datafusion-common config.rs:240），PKS SessionConfig 未显式开 | `.with_information_schema(true)`（两处 context 构建同口径）——DF 自带 tables/columns/schemata/views 虚拟表按注册 catalog 自动展开，零自研。MySQL 专有扩展列（table_comment 等）不在 DF 表面 → 转为列缺失报错（语料期正确暴露能力边界，不再整表 not found） | information_schema not found 51→**0**；pks-native 152/152（含 information_schema 用例）；sqlite 659/1000 |

## 战果

- **B25 基线 12674 ok / 1150 err → B26 终验 12679 ok / 1145 err**：+5 ok / -5 err
  （51 条 not found 转为执行后其余错误——多数转列缺失后语句失败保持 err，5 条
  选非扩展列的过）
- **对 BATCH-13 基线 82.7% 累计 +8.5pp**

## honest 备注

- information_schema 51 条全消的 ok 净收益只有 +5：DF 的 information_schema
  表面**不含 MySQL 扩展列**（table_comment/column_comment/index_comment/
  engine/table_rows 等）——原 51 条 not found 现在变成 Schema error: No field
  named table_comment（err 计数不变，但**错误位置从"表不存在"推进到"列缺失"**，
  能力边界诚实暴露）。要真正收这批需要自研 MySQL 兼容 information_schema
  视图（engine 层立项，挂账）
- gis-rtree Δok -5 = 已知 flaky 对冲（B20 起反复出现，单隔离跑两轮数字一致）

## 回归验证

- `cargo check --lib` 零错误；runner 19/19
- pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**
- 台账：target/slt-ledger-b26b/（终验）、b26（首轮挂死）、b26-gmm（单文件探针）

## 过程注记：group_min_max 全量挂死（38/101 规律性待查）

B26 两轮全量均在 (38/101) group_min_max_ps_protocol.slt 挂死（CPU 零增长），
单文件 90s 探针**通过**、杀进程重跑全量**通过**。与 B25 首轮挂死同位置——
该位置规律性上升（3 次中 3 次在此附近），但单文件无罪 + 重跑可过 = 跨文件
状态泄漏偶发放大。已列入"跨文件状态泄漏"立项（B20/24/25 备注累计），不阻塞
本批结论。
**→ plan57 终裁（2026-09-24）**：soak38 同清单（末位=本挂死位）两轮背靠背
通过、free 曲线平直——状态泄漏模型出局，定性为**外部环境窗口事件**
（B25/26 时段同事构建/soak 常驻，机器级资源挤压的偶发放大）。同位置 3/3
的"规律性"实为全量跑批到达 38 位耗时最长、最易撞上挤压窗口的采样偏差。
