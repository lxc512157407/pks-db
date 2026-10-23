# plan52：竞争定位评分核验与缺陷弥补路线图

> 背景：外部提交的两份材料——①六大数据库相对评分表（PKS-DB vs TiDB/PostgreSQL/ClickHouse/OceanBase）；②缺陷弥补路线图（四梯队 P0-P4）。
> 本文按 AUDIT-SOP 纪律逐条核验后采纳：**修正 6 处过时/失准断言，确认 6 处属实**，产出修正版路线图。
> 姊妹篇：[plan51](plan51-arrow-payload-roundtrip-elimination.md)（Arrow 载荷往返税，性能向）；本文是竞争定位与生态向。
> 日期：2026-09-19 基线 commit f81a0861

---

## 一、核验方法与总判定

材料的价值判断**成立**："不要全面追平，要非对称竞争"（补采用门槛 + 补核心场景 + 拉开差异化代差 + 战略放弃）与 roadmap 既有判断一致；评分表框架可用但**6 处事实断言过时/失准**，采纳前必须修正——否则路线图会排错优先级（最典型：审计 retention 已实现却被列为待补项，会导致重复开工）。

---

## 二、评分表 / 路线图断言核验（逐条）

### 2.1 修正的 6 处

| # | 材料断言 | 核验结果 | 证据 |
|---|---------|---------|------|
| 1 | "PksHook 10 挂载点" | **过时**：13 挂载点（写 10+读 3），12/13 接入主路径（写 9/10 + 读 3/3） | `crates/pks-hooks/src/lib.rs`（on_query/before_scan/on_result，plan40 P0）；`select.rs:65/83/121/124/412` 读路径全接 |
| 2 | "`on_batch` 仍走旧 `WalReplicationHook`" | **层级混淆**：PksHook 侧适配器是 `RaftFlowHook`（hooks/adapters/raft_flow.rs）；`WalReplicationHook` 是 pks-distributed 层独立 trait（wal_hook.rs:33），被 RaftFlowHook 包装——这是刻意的组合设计而非遗留债务 | `crates/pks-distributed/src/wal_hook.rs:33/198` + `hooks/adapters/raft_flow.rs` |
| 3 | "审计 retention 归档未做，审计表持续追加" | **已过时**：retention GC 已完整实现——`start_retention_gc`（audit_log.rs:730）后台线程 + 超期先归档 WORM 文件（保留完整 SM3 链）再删 + 条数 FIFO 驱逐；`AuditConfig.retention_days` 字段存在（audit_config.rs:30，默认 0 禁用） | `crates/pks-executor/src/audit/audit_log.rs:730/794` + `crates/pks-common/src/audit_config.rs:28-41`；architecture.md:218/:393 两处"未实现"表述已在本轮对齐修正 |
| 4 | "TPC-C 混合负载测试需公开（隐含从零做）" | **成本高估**：tpcc_lite_bench.rs 已存在（plan41 W2-6，标准 5 事务混比语义：NewOrder 45%/Payment 43%/OrderStatus 4%/...），HTAP 边界验证是从"精简变体"升级为"公开可复现报告"，不是从零 | `benches/tpcc_lite_bench.rs:1-4` + `benches/ycsb_lite_bench.rs:3` |
| 5 | "Python SDK 从 ctypes 升级到 PyO3" | **与既有设计决策冲突**：audiences.md:134/faq.md:355-356 明确"ctypes 直接调 DLL，不依赖 PyO3、不发布到 PyPI"是**刻意选择**（零安装、零 Python 版本耦合）。升级 PyO3 是设计决策变更，不是缺陷修复——列入"需用户拍板"项，不直接采纳 | `docs/audiences.md:134` + `docs/faq.md:355-356` |
| 6 | "投机列拼装 P2 排期 2-3 人月" | **与负载证据门冲突**：architecture.md:825 明确标 🟠"需先有负载证据"；AUDIT-SOP §5"大改不定负载前提"。排期前必须先出并发单写压测数据（1ms 窗口内死时间实测），否则是负 ROI。**后记（2026-09-19）**：已消化——以存储层旁路形态实现（正确性零依赖 + 集合校验兜底，风险敞口远小于原 WAL 窗口改造方案），architecture.md 该条已转 ✅；收益数字验证任务移 plan51 §十四（任务 A feature 开关 + 任务 B 命中收益基准），原"先压测再排期"门由"默认开 + 压测收尾"替代（用户拍板） | `docs/architecture.md:825`（现已 ✅）/ `crates/pks-storage/src/pax_backend/speculative_columns.rs` |

### 2.2 确认属实的 6 处

| # | 材料断言 | 证据 |
|---|---------|------|
| 1 | "33 [Full] / 100 [Partial] / 1 [Stub]" | roadmap.md:7（134 个论文实现文件口径） |
| 2 | LangChain/LlamaIndex 适配器"待开始" | roadmap.md:1621-1622（v2.3 P1 📋 待开始） |
| 3 | K8s Operator "CRD 类型有、controller 未接" | `crates/pks-obs/src/k8s/operator.rs:9-56`（PksDbClusterSpec + ReconcilePlan 类型层齐备）+ deploy/chart/templates/cluster-crd.yaml；无 controller-runtime/kube-rs 依赖 |
| 4 | 密评/等保/三权分立未完成 | roadmap.md:123-133（⬜ 三权分立 / ⬜ 提交等保三级测评） |
| 5 | ZeroizeOnDrop 已有 | `crates/pks-bitcask/src/crypto_guard/guard.rs:16/29`（sm2_keypair/sm9_master Drop 清零） |
| 6 | pks-pgwire 存在 | `crates/pks-pgwire/`（pgAdmin/psql 连通性打磨是增量工作） |

### 2.3 评分表本身的可采纳结论

修正确断言后，评分表的**结构性判断成立**：

- **领先维度**（评分 9-10 无异议）：AI 原生协议（DSQP）/ Agent 友好 / 国密信创 / 横切插件架构 / 单机-分布式统一 / 点查（25ns，微基准口径）/ PaxBlock→Arrow 列式同构。
- **落后维度**（评分 3-5 无异议）：生态成熟度 / 生产验证 / 工程落地深度 / 协议标准化（DSQP vs SQL 50 年生态）。
- **战略结论成立**：不打通用 OLTP 正面战，聚焦"AI Agent 原生 × 信创国密 × 嵌入式到云原生统一"交叉带。

### 2.4 MTR 全量语料测绘基线（2026-09-19 增补，§三 P1 方言覆盖项的证据基座）

> 数据口径：MySQL 官方 MTR 测试语料 1403 文件 / 70,350 语句，经 mysql_mtr_to_slt.py 转换 + mysql_dialect_normalizer.py v1.4 归一化后由 slt_corpus_runner 执行（台账 target/slt-ledger/）。
> 本节是实测输入不是排期承诺——实现排期与取舍在 §三 P1 落地时复核。

**通过率演变**（同语料三版归一化）：

| 归一化版本 | 抽批口径 | 通过率 | 主要修复 |
|---|---|---|---|
| v1.2（修复前） | 3 文件抽批 | 43% | 基线 |
| v1.3+eval 过滤 | 3 文件抽批 | 53% | eval 命令过滤 / DROP TABLES 复数形态 / DROP IF EXISTS / 标识符大小写折叠 / hex·sha2·group_concat 别名 |
| 全量 v1.2 口径 | 1403 文件（1053 完成，内存熔断剩 350） | 55.2%（38,374 ok / 31,217 err） | 待 v1.4 归一化全量复跑更新 |

**真实能力差距 Top 清单**（归一化后剩余 err，按使用频率排序）：

| 差距 | 全量指纹计数 | 性质 | 层级 |
|---|---|---|---|
| ALTER TABLE CHANGE/MODIFY COLUMN | ~96/抽批 3 文件（全量未跑完） | MySQL 高频方言（列改名/改类型）；标准 SQL 无此形态 | DF planner 拒绝 → 需 router 拦截改分发（Plan52 ALTER 五层的后续） |
| ALTER TABLE … PARTITION/ALGORITHM 等子句 | ~140/抽批 | MySQL 专有子句 | parser 拒绝 |
| CREATE TABLE … PARTITION BY | 连坐源头（SELECT not found 49+30/抽批） | 分区表建表失败 → 后续语句连坐 | DF planner |
| SHOW 扩展形态（EXTENDED/IN/COLUMNS） | ~29/抽批 | MySQL 运维面 | DF 不支持 |
| hex/sha2 字符串语义 | 5/抽批（别名已映射 encode(x,'hex')） | 语义差异：MySQL HEX 吃字符串，DF to_hex 只吃 Integer | 归一化层已兜 |
| 标识符大小写（存储层正统折叠） | 连坐消减中 | MySQL lower_case_table_names=1 语义；当前归一化 SQL 层折叠（快修），存储层 create_namespace 折叠涉及持久化兼容挂账 | pks-bitcask namespace_mgmt |

**已实现不占坑**：RENAME TABLE/COLUMN、ADD COLUMN、DROP TABLE IF EXISTS（Plan52 ALTER 五层，alter_table_tests 8/8 绿）；eval/控制流指令过滤、函数别名、大小写折叠均在语料归一化层（scripts/mysql_dialect_normalizer.py v1.4）。

---

## 三、修正版缺陷弥补路线图

材料四梯队框架保留，修正条目后按核验状态重排：

### P0（采用门槛，立即做）

| 项 | 内容 | 成本 | 修正说明 |
|----|------|------|---------|
| 密评+等保 | 常量时间比较补全 / 私钥清零路径补全（ZeroizeOnDrop 已有，查漏）/ 三权分立 / 提交商用密码认证 + 等保三级 | 3-6 人月+认证周期 | 原样采纳；这是信创刚需硬门槛 |
| 生态工具链 | MCP 客户端配置模板（Claude Desktop/Cursor/Continue/Cline）/ pksdb-langchain + pksdb-llamaindex / Postman-Bruno 集合 / 端到端 demo 仓库 | 1-2 人月 | 原样采纳；roadmap v2.3 P1 已列，提前落地 |
| 文档能力矩阵 | [Full]/[Partial]/[Stub] 能力矩阵页 + 3 分钟快速开始（三入口）+ 诚实对比页 + 双口径基准报告 | 2-3 人周 | 原样采纳；IMPLEMENTATION_ADEQUACY.md 已有底稿 |

### P1（核心场景能力）

| 项 | 内容 | 成本 | 修正说明 |
|----|------|------|---------|
| 存算分离完成度 | Operator controller 接线（CRD 类型已备）/ 连接池+请求路由 / 集群级快照升级 | 4-6 人月 | 原样采纳 |
| 事务成熟化 | 2PC 恢复 always-abort → 可配置 resume-commit / 隔离级别边界测试 / 长事务超时回收 | 3-5 人月 | 原样采纳；坚持 OCC+RR+2PL 不引入 MVCC |
| SQL 兼容务实化 | 两翼：①连通性——JDBC/ODBC 桥接 + pgwire 连通性打磨（psql/pgAdmin）；②方言覆盖——MTR 语料实测差距清单（§2.4）按使用频率排期，首批候选 ALTER CHANGE/MODIFY COLUMN（MySQL 高频）与 CREATE PARTITION 连坐消减；归一化层（脚本）与引擎层（源码）的分工实现期复核 | 3-4 人月（①原样采纳；②增量按 §2.4 清单另行估） | 扩充：原条目仅连通性，增补方言覆盖翼；定位仍是"SQL 生态工具当 DSQP 只读客户端"，方言覆盖服务于迁移采用门槛 |

### P2（竞争力增量）

| 项 | 内容 | 成本 | 修正说明 |
|----|------|------|---------|
| 挂载点 P1/P2/P3 | 事务/DDL/生命周期/分布式事件挂载点落地；before_wal/before_batch 引入首个消费者 | 2-3 人月 | 原样采纳（plan40 路线） |
| HTAP 边界验证 | **从 tpcc_lite_bench 升级**为公开可复现混合负载报告 + 对比 TiFlash | 1-2 人月（原估 2-3） | **下调**：精简基准已存在，是增量非从零 |
| Adaptive Cache 闭环 | moka L1 + 推荐策略重建 L2 / 定期重建实例 | 2-4 人周 | 原样采纳 |
| 审计 retention | ~~待做~~ **已实现**，仅剩：文档对齐（本轮已修）+ 归档目录运维说明 | ~0 | **移出路线图**：材料基于过时信息误列 |

### P3（需拍板/需证据）

| 项 | 内容 | 前置条件 |
|----|------|---------|
| Python SDK PyO3 化 | ctypes → PyO3 + async + 类型提示 + PyPI 发布 | **需用户拍板**：与 audiences.md 既有设计决策冲突，非缺陷修复 |
| 投机列拼装 | 并发写入路径旁路异步拼列，rotate 命中跳过 V2/V3 解码+rebuild | **已实现**：SpeculativeColumns（存储层旁路形态，喂-拼-取-弃），详见 architecture.md:805；收益压测任务（feature 开关 A + 命中基准 B）见 plan51 §十四 |
| CRDT 接 Raft | WalEntry CRDT 类型 + apply 无冲突合并（GCounter/PNCounter/LWW-Register 先行） | 1-2 人月，优先级低于 P1 |
| Cypher/R-Tree 补全 | WHERE 扩运算符 / R* Split 动态插入 / .pksr 持久化 | 按场景需求排 |

### P4（长期）

| 项 | 内容 |
|----|------|
| DSQP 标准化 | GB/T 提案 + 开源规范参考实现 + 第三方采用方 + 社区 |
| Arrow Flight / HTTP 内容协商 | plan51 §六远期观察项，负载证据先行 |

---

## 四、与其他 plan 的关系

| plan | 主题 | 关系 |
|------|------|------|
| plan51 | Arrow 载荷往返税（出口直通/入口直灌/simd-json） | 本文 P2 性能项的细化执行册 |
| plan40 | 挂载点路线图 | 本文 P2"挂载点 P1/P2/P3"的上游 |
| plan41 | 基准与覆盖 | 本文"HTAP 边界验证"的基准基座（tpcc_lite/ycsb_lite） |
| roadmap v2.3 | LangChain/LlamaIndex P1 条目 | 本文 P0 生态工具链的具体化 |

---

## 五、本轮文档对齐记录（核验副产物）

| 文件 | 位置 | 原表述 | 修正为 |
|------|------|--------|--------|
| architecture.md | :218（mermaid AUDIT 节点） | "retention_days 归档为规划项，未实现" | 已实现（start_retention_gc，默认 0 禁用） |
| architecture.md | :393 | "当前 AuditConfig 无此字段，审计表持续追加" | 字段已存在（audit_config.rs:30），>0 启动 GC 线程 + WORM 归档 |

---

## 六、验收

- [x] 评分表 6 处过时/失准断言修正并附证据
- [x] 6 处属实断言确认
- [x] 路线图重排：审计 retention 移出 / HTAP 成本下调 / PyO3 与投机列拼装标记拍板/证据前置（2026-09-19 更新：投机列拼装已以存储层旁路形态实现，脱离 P3 观察区）
- [x] 与 plan40/41/51 关系明确
- [x] architecture.md 两处 retention 漂移同步修正
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**：本计划为文档/台账/分析类，无单一代码 crate 锚定；实证见登记册该行 note 及审计交付物。
- **登记册 note**：核验+6处失准修正建议(部分已实现如retention);分析类落地
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

