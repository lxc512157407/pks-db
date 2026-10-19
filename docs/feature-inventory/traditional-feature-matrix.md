# 传统功能完备性矩阵（代码实证版，2026-10-19）

> **验证方法**：每项均经**源码符号搜索（file:line）+ 提交记录 + 语料通过率**
> 三方交叉验证，不采信旧文档描述（文档普遍滞后）。本文件即最新基准——
> 旧文档与本矩阵冲突处以本矩阵为准。
> 目标口径（用户拍板 2026-10-19）：**传统 + 向量原生合一**——传统面是
> "及格前提"（PG 有的传统功能我们也要有，非兼容 PG），向量是差异化。
> 缺传统面 = 重型向量库，用户须再配传统库依托 → 原生优势归零。

## 一、已验证具备（代码 + 测试 + 语料三方实证）

| 功能 | 代码锚点 | 测试/语料证据 | 备注 |
|:---|:---|:---|:---|
| 窗口函数（含 PG EXCLUDE 方言） | context/frame_exclude_e2e_tests.rs:93-111 | e2e `OVER (ORDER BY ... EXCLUDE ...)` | DF 55 内核 + 方言细节已接 |
| CTE（含递归） | DF 55 内核直通 | select1-5 语料 **8,884/8,884 = 100%**（v9.1） | 人写复杂查询全通过 |
| 视图（持久化） | router/create_view_tests.rs:38；ctor.rs:276 会话重注册 views.json | e2e 建查删 + 重启恢复 | |
| UPSERT（ON CONFLICT DO NOTHING/UPDATE） | sql_compat_integration_tests.rs:114,135 | e2e 幂等/改写两形态 | |
| 主键/NOT NULL 强制 | 引擎写路径 | mtr 语料 46 条"PK NULL 拒绝"实锚（PKS 比 MySQL 严格） | |
| SEQUENCE 序列 | pks-engine/src/sequence.rs（可编程性 #9）；sequences.json 持久化 | route.rs:2911 跨重启接线 | |
| 正则 regexp_matches（PG 复数形） | context/external.rs:152 | pg-regress v5 指纹 19 处根修后 | |
| 聚合扩展（stddev/array_agg 系） | context/external.rs:140；ordered_set_udaf.rs | mtr v5 指纹根修 | |
| 时钟基础（current_date/now） | context/external.rs:48-49 | date_add/current_date UDF 已注册 | 时区面仍缺（见下） |
| SAVEPOINT / LIMIT-OFFSET / CHECK 约束 DDL 解析 | entity_def.rs:34,64；route.rs:1816 | CHECK 元数据 + ALTER 支持 | **强制求值见缺口表** |

## 二、验证发现的真实缺口（本轮五处穷尽搜索定罪）

| 缺口 | 现状（代码实证） | 完备性影响 | 建议批次 |
|:---|:---|:---|:---|
| **CHECK 约束写路径强制** | 只有元数据（entity_def）+ DDL 解析（route.rs:2438）+ information_schema 可见；INSERT 违例**不拒绝**（engine/executor/pax 写路径零求值命中） | 高——约束不强制=摆设 | 独立批（写路径钩子天然挂点：before_batch 闸门） |
| **外键参照完整性强制** | 同上：ForeignKeyConstraint 元数据 + DDL（route.rs:1832）+ ORM 可见性；写路径零强制 | 高——同上 | 与 CHECK 同批（同一闸门） |
| **timestamp 时区/特殊字面量** | today/epoch/now 字面量不认（pg timestamptz 0%，152q） | 中 | plan64 时钟基建（已挂账） |
| **generate_series 表函数族** | ctor.rs:220 挂账（DuckDB 语料 226 条） | 中 | DuckDB 线批次 |
| **date/time 函数族广度** | date_add/current_date 在；date_trunc 等族未扫到 | 中 | pg_catalog 批 B 连带 |

## 三、语料级语义磨平差距（功能在、边缘语义差）

| 域 | pg-regress v16 通过率 | 主因（指纹实证） |
|:---|:---|:---|
| timestamp/time | 0% / 0% | 特殊字面量 + 时区（plan64） |
| join | 3.7% | $$ 美元引号 TokenizerError（12 条）+ fixture 级联残留，**非算子缺失** |
| window | 3.2% | 窗口行展开渲染序（功能本体已通，见一） |
| aggregates | 8.6% | cast 细节 10 条 + duplicate schema（**B89 改写器可跨线复用**） |
| views | 8.3% | `No field named is_updatable/utc_offset` = **pg_catalog 系统列缺失（批 B）** |
| int/select/strings/date | 24-36% | cast 规则 + 渲染格式 |
| boolean/collate/float/union/json | 53-84% | 基本能打 |

## 四、完备度结论（2026-10-19 基线）

- **骨架完备度 ~85%**：通用传统功能项（CRUD/JOIN/聚合/窗口/CTE/视图/序列/
  UPSERT/主键强制/正则/时钟基础）全部有真实现；两项真实缺口 = **约束强制**
  （CHECK/FK 写路径）+ 时区深水区
- **语义磨平度 ~55%**（pg-regress 加权）：批 B（pg_catalog）+ B89 跨线复用 +
  plan64 时钟三个杠杆落地后可显著抬升
- **与"传统+向量原生"目标的距离**：不是功能面性缺失，是**约束强制一个硬缺口
  + 三类边缘语义磨平**。约束强制建议列为下一切片 P0（它是"能当传统库用"的
  诚信底线——建了约束不拦违例比没有约束更糟）。

## 五、锚点与复验方法

- 交叉验证时间：2026-10-19（基线 commit 1d28f2f31）
- 否定性断言（"CHECK/FK 无写路径强制"）五处穷尽记录：①git grep 全仓
  CheckConstraint/ForeignKeyConstraint 排除 entity_def/information_schema →
  仅 DDL 解析命中；②engine db_api/db_ddl 写路径零命中；③pax/executor 写路径
  零命中（仅 checksum 误命中已排除）；④测试目录无 constraint 强制 e2e；
  ⑤mtr 语料约束族通过率佐证（仅主键有拒绝实锚）。复核命令：
  `git grep -rn 'CheckConstraint|ForeignKeyConstraint' -- crates/ | grep -v entity_def | grep -v information_schema`
