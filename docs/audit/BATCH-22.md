# BATCH-22 审计登记册（CREATE TABLE ... LIKE 实现——跳过族转正为标准 SQL 能力，2026-09-22）

- 基线 commit: 工作区（plan55 外部语料战役线第十二批，接续 BATCH-21）
- 触发: B21 剩余 `No field named` 73 条细分：63 条"真缺列"中 **partition_datatype
  .slt 34 条为最大簇**——根因 = `CREATE TABLE t2 LIKE t1` 被 runner 当 admin cmd
  跳过（BATCH-13 第九批）→ t2 永不存在 → 后续全部查询缺列级联。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|---|---|---|---|---|---|
| 22-🟠-1 | 🟠 | crates/pks-datafusion/src/router.rs CreateTable 分支（新 LIKE 段） | `CREATE TABLE t2 LIKE t1` 跳过 → t2 不存在 → partition_datatype 34 条 `No field named` 级联（该文件最大错误簇） | router 实现标准 SQL `CREATE TABLE ... LIKE`：从 entity_graph 取源表 EntityDef **克隆 schema**（列定义/DEFAULT/NULL/PK 全克隆，数据不克隆——LIKE 只复结构）；IF NOT EXISTS 幂等跳过；目标已存在报 Catalog Error；源表不存在报 TableNotFound。sqlparser AST（`ct.like: Option<CreateTableLikeKind>`，Plain/Parenthesized 两形态）零成本接入 | partition_datatype 单文件探针 269/93 → **336/26**（-67 err） |
| 22-🟡-2 | 🟡 | tests/slt_corpus_runner.rs is_mysql_admin_cmd | `create table like` 在跳过族（BATCH-13 决策：当时无实现） | 撤出跳过族，放行到 router 真执行 | runner 19/19；全量 sweep ok +79 |

## 分层决策记录（跳过族→实现族的转正）

BATCH-13 把 `create table like` 划入"引擎无能力，跳过不毒化"——本批核证
sqlparser 已原生解析（`CreateTableLikeKind`）+ PKS entity_graph 有全量 schema，
**实现成本一行克隆 vs 34 条级联错误**，跳过决策过期，转正为实现。纪律沉淀：
**跳过族要定期复审——引擎能力增长后，跳过决策可能从"正确降级"变"人为致残"**。

## 战果（mysql-mtr-10pct 101 文件全景）

- **B21 基线 12483 ok / 1230 err（90.5%）→ B22 终验 12562 ok / 1151 err
  （91.0%）**：+79 ok / -79 err
- `No field named` 73 → **37**（-36；含 LIKE 级联 34 + 其他 2）
- partition_datatype.slt：269/93 → 362/57（单文件 -36 err）
- **对 BATCH-13 基线 82.7% 累计 +8.3pp**

## 回归验证

- runner 19/19；`cargo check --lib` 零错误
- pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**（零误伤）
- 台账：target/slt-ledger-b22/ + b22-pks/ + b22-slt/ + b22-probe/

## 剩余 No field named 37 条构成（下批候选）

- new_col 族（heap_btree/heap_hash）：ALTER ADD COLUMN 被 skip_alter 跳过的下游
  （BATCH-12 决策链）——若实现 ALTER ADD COLUMN 可消
- SELECT 位双引号字符串（`SELECT "OK"` / `"1" AS SEQ`）：MySQL 与标准 SQL 语义
  冲突位，B17 有意保护标识符面（sqlite 回归风险），挂账
- csv/opt_hints 零星 stale provider 面：跨文件状态泄漏既有问题
