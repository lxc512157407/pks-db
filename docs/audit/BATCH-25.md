# BATCH-25 审计登记册（混合 JOIN 链嵌套化 + CAST AS BINARY→BYTEA，2026-09-22 深夜）

- 基线 commit: 工作区（plan55 外部语料战役线第十五批，接续 BATCH-24）
- 触发: 收尾盘点后对 other 664 条细扫，发现两簇漏网可动面。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|---|---|---|---|---|---|
| 25-🟠-1 | 🟠 | scripts/mysql_mtr_to_slt.py `_NESTED_JOIN_RE` | `LEFT JOIN t3 INNER JOIN t4 ON cond`——ON 只挂 t4，t3 的 LEFT JOIN 无条件 → DF "join condition should not be empty"（27 条）。MySQL 语义 = ON 向左结合成嵌套 join，标准 SQL 要求每 JOIN 有条件 | **等价改写为标准括号形**：`LEFT JOIN (t3 INNER JOIN t4 ON cond)`——嵌套 join 的 ON 属于整体，语义与 MySQL 左结合一致。守门：LEFT/RIGHT 后跟 INNER/CROSS JOIN 且链上有 ON 才改；纯 INNER 链与已带 ON 的单 JOIN 不动 | self-test 41/41（+3，含老用例 B19+B25 两步叠加断言更新）；join condition empty 27→**18**（残量为 USING 形态与更深层嵌套） |
| 25-🟡-2 | 🟡 | 同上 `_CAST_BINARY_RE` | `CAST(x AS BINARY)` → DF planner "Unsupported SQL type BINARY"（9 条）——DF planner 只认 BYTEA→Binary，Binary/Varbinary/Blob 全 not_impl | 改写为 `CAST(x AS BYTEA)`（语义同为字节串） | type BINARY 9→**1**（残量为 `binary repeat()` 前缀运算符 1 条，形态不同挂账） |

## 战果

- **B24 基线 12669 ok / 1155 err → B25 终验 12674 ok / 1150 err**：+5 ok / -5 err
- **对 BATCH-13 基线 82.7% 累计 +8.5pp**（战役累计 BATCH-11~25）

## 过程注记：全量跑批偶发挂死（非本批引入）

首轮全量卡死在 (38/101) group_min_max_ps_protocol.slt（CPU 零增长挂死，杀进程）。
定性：该文件**不含任何本批改写形态**（grep 零命中）；前 38 文件子集单独跑
**全过**（6956/507）；全量重跑**通过**。结论 = 预存偶发挂死（跨文件状态泄漏
的另一面相），与本批改动无关，已在 B20/24 备注的"跨文件状态泄漏"立项范围。
**→ plan57 终裁（2026-09-24）**：soak38 同清单两轮背靠背 38/38 通过（free
平直、挂死位 0.1s）——进程内状态累积证伪，本观测定性为**外部环境窗口
事件**（内存挤压期偶发）。详见 plan57-sweep-isolation.md v1.6。

## 回归验证

- self-test **41/41**（+3）；runner 19/19
- pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**
- 台账：target/slt-ledger-b25/ + b25-pks/ + b25-slt/ + bisect/gmm-probe（挂死定性）

## 剩余簇终局盘点（同 BATCH-24 结论，复核后维持）

语料侧可动面已榨干：空 join 条件残量 18（USING/深嵌套，收益<10 且形态复杂）、
其余均为引擎立项面（空间/全文/auto_increment/information_schema 扩展/DF 常量
折叠）。战役在语料/转换器层正式收束。
