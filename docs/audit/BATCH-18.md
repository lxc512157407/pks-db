# BATCH-18 审计登记册（DROP TABLE IF EXISTS 化 + already exists 级联链定案，2026-09-21 深夜末）

- 基线 commit: 工作区（plan55 外部语料战役线第八批，接续 BATCH-17）
- 触发: B17 后剩余 1358 err 中 table not found 级联 205 为最大头。溯源发现
  DROP 链断裂：74 条 `DROP TABLE t1;`（无 IF EXISTS）对不存在的表报错
  （全部 statement ok 块，74/74 核证）→ 后续 CREATE already exists 级联。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|------|------|-----------|------|------|-----------|
| 18-🟠-1 | 🟠 | scripts/mysql_mtr_to_slt.py `_DROP_NO_IF_RE`（新规则） | **DROP 无 IF EXISTS 报错毒化**：MTR 语料的开场 DROP 依赖 mysqltest `disable_warnings` 语境（表不存在是常态），转 SLT 进 statement ok 块后引擎按标准 SQL 报 "table not found"（74 条）→ 建表序列断裂 | 转换期补 IF EXISTS（`DROP TABLE t1;` → `DROP TABLE IF EXISTS t1;`）——不改"表要删掉"意图，与 MTR 错误容忍语境等价 | self-test 26/26（+1 DROP 用例）；语料重生成 myisam.slt IF EXISTS 化 40 条 |

## 战果（mysql-mtr-10pct 101 文件全景）

- **B17 基线 12363 ok / 1358 err（89.5%）→ B18 终验 12418 ok / 1303 err（89.9%）**：
  +55 ok / -55 err；table not found 205 → **151**（-54）
- **对 BATCH-13 基线 82.7% 累计 +7.2pp**

## already exists 30 条定案（挂账裁决）

溯源链条：原始 .test 的 `--error ER_FIELD_TYPE_NOT_ALLOWED_AS_PARTITION_FIELD` +
分区 DDL（如 `PARTITION BY RANGE COLUMNS(a)` 的 FLOAT/DOUBLE 列）期望建表失败；
PKS 分区语义降级单表后**建表意外成功** → statement error 块的"期望错误"未raise
（expected_error_not_raised 87 条，create table 29 + delete from 15 + update pt_* 系）
→ 表残留 → 后续 ok 块同表 CREATE 撞 already exists（30 条，partition_column 9 条为主）。

**裁决：挂账**。根修 = 引擎侧分区列类型校验（RANGE/LIST COLUMNS 不接受 FLOAT/
DOUBLE/SET 等分区键——MySQL 校验规则）+ DELETE/UPDATE 分区裁剪语义，是正经引擎
功能不是语料侧 hack。语料侧强 drop 会掩盖真差距。

## 回归验证

- 转换器 self-test **26/26**（+1）；语料重生成 101 文件 / 14614 语句
- pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**（零误伤）
- sweep 无 panic

## 剩余 top（下批候选，B18 终验口径）

- table not found 151（根 CREATE 分散：类型解析/函数/语法，需逐文件治）
- ParserError 161（CTE/子查询/边缘语法）
- not implemented 93 / No field named 64 / 优化器类型推导三兄弟 137
- expected_error_not_raised 87 + already exists 30（分区语义深水区挂账）
