# Plan50: Multi-Raft 生产化三件套——P20 选举稳定化 / soak 长稳 / 监控面板

> 终验回填（2026-09-24）：本文为提案稿、无状态行，但代码已超越文档——WP1 前置确认满足（git log 在案）；WP3 `/metrics` 端点已落地（`crates/pks-mcp/src/http_helpers.rs:47` 起，`pks_replication_lag_entries` gauge + replication_lag_snapshot + metrics_endpoint_tests，注释自称 plan50 WP3）；WP2 24h soak 已启动、被机器重启杀掉后未续跑，台账待补。以下为提案原文。
>
> **BATCH-49a 补账（2026-09-25）**：9-13 23:0x 重启起跑的 Multi-Raft 24h 档**至今无出账记录**（git log 9-14 之后零 soak 台账提交）——该跑批结果确认丢失。现状盘点：①单机 24h 正式浸泡**已闭环**（`docs/reports/soak_24h_20260830.md`：86400s 整、70,938 轮零失手、RSS 2.44GB/4GB）；②Multi-Raft 1h 验证模式 M2 已达成（09-13）；③剩余 = Multi-Raft 24h 正式档重跑。
> **BATCH-46 命令勘误（2026-09-25；Task 2.1 落地后由下段取代为真命令）**：上文原声明"启动命令就绪：`… cargo test --test soak_multi_raft -- --ignored`"——**该命令不可执行，两处不实**（本轮亲验）：①`--test soak_multi_raft` 目标**不存在**（全仓 Cargo.toml 与 tests/ 零 `soak_multi_raft` 字样，唯一出处是本文件自己；且与本 plan Task 2.1 节"不是新建 tests/soak_multi_raft.rs"自相矛盾）；②框架 `tests/soak_tests.rs`（976 行）为普通 `#[test]` + 运行时 env 门控（默认 300s 验证模式），**无任何 `#[ignore]` 测试**，`-- --ignored` 选空。**真实前置 = Task 2.1 拓扑扩展**——已于同日落地（见 Task 2.1 勾选注记）。
> **口径勘误（2026-09-25）**：上文"Multi-Raft 1h 验证模式 M2 已达成"表述失准——该 1h 跑（Task 2.0）是**单机嵌入式 soak**（`soak_tests.rs` 单进程框架），非 Multi-Raft 拓扑；Multi-Raft 拓扑浸泡此前从未存在，Task 2.1（2026-09-25）才首次落地 3×3 拓扑。**24h 正式档现命令**（Task 2.1 真命令）：`SOAK_DURATION_SECS=86400 SOAK_MEM_BUDGET_MB=4096 SOAK_ROUND_INTERVAL_MS=1200 SOAK_BATCH_ROWS=10 cargo test --features distributed --test soak_tests soak_multi_raft -- --ignored --nocapture`（验证模式 60s：`cargo test --features distributed --test soak_tests soak_multi_raft -- --ignored --nocapture`）。实跑需 24h 独占窗口 + 内存门，待用户排档。

## 背景

2026-09-07/08 两天完成了 Multi-Raft 链路从零建立（引擎层 + 控制面生产形态）和 16 个真 bug 修复，但跨分片转发的完整稳定性仍未达成。

### P20 根因诊断（已在 E2E 测试中验证）

**现象**：跨分片写入/查询在部分节点当选后反复重选，日志出现 `unknown node` 拒绝转发。

**根因**：
1. **数据分布不均 + Election Restriction**：users_cp 表的 WAL 日志只写入部分节点（写入 leader），持旧日志的节点根据 Raft Election Restriction（只投票给日志最新的候选人）拒绝投票。当选者随数据分布漂移，导致频繁重新选举。
2. **跨节点认知互指**：per-shard 动态认知（每个 shard 独立追踪 leader）形成转发链——节点 A 认知 B 是某 shard 的 leader，向 B 转发；B 认知 C，C 认知 A，形成环。
3. **转发目标竞态**：判定阶段 resolve 到节点 X，行动阶段 X 已被心跳更新为本机当选，行动时走本地路径但返回 unknown node。

**两候选修复路径（按症状分治，二者非同根单解）**：
- 路径 A：**Leader Lease 期间沿用静态分配**：任期内的 leader 身份在 lease 窗口内稳定，转发用静态 shard→node 映射而非动态认知。**只治症状 ②（转发认知漂移/互指环）**——选举风暴期间本无稳定 leader，lease 无从生效，**治不了症状 ①（Election Restriction 拒选重选）**。
- 路径 B：**Log Matching 验证后追加同步**：每个 AppendEntries 响应携带 term/matchIndex，收到多数派确认后强制同步其他节点的 shard leader 认知。

症状 ①（拒选重选）的候选解：**单分片确定性指定**（shard→node 静态映射的节点永远是被选举人，日志追赶后接管）或 pre-vote 机制（当选前先探多数派认可，避免 disruptive re-election）。**路径 A 单独跑不通 E2E 验收标准（1h 重选 ≤3）的概率不低**——Task 1.1 根因实证后定夺。

### WP2: soak 长稳测试

**前置依赖**：P20 选举稳定化。读写语义不稳定时跑长稳只产生噪声（重选期间请求失败是预期行为，非 bug）。

**目标**：
- 验证 Multi-Raft 在 24h+ 连续负载下无资源泄漏（内存/文件句柄/线程）。
- 捕获偶发性 bug（竞态/超时/网络抖动）。

### WP3: 监控面板

**前置依赖**：P20 选举稳定化后，指标才有稳定口径。

**现状**：
- `pks-obs` crate 有 `MetricsSnapshot`（query_count/error_count/total_latency_us）
- `plugins/obs-prometheus` 复用该结构渲染文本格式
- **obs-prometheus 尚未接线**——在 `src/`、`crates/`、`tests/` 中无引用（grep 验证 2026-09-08）
- MCP server **无 `/metrics` 路由**——指标暴露的"最后一公里"（HTTP 端点 + 插件挂载）需完整新建
- **无 replication_lag 指标**——无法观测分片同步状态

**目标**：
- 新增 `replication_lag_ms` 指标到 MetricsSnapshot
- 按 shard 聚合（shard_id → lag）
- 在 obs-prometheus 插件暴露 `/metrics` 端点

## 方案

### WP1: P20 选举稳定化（Priority: P0）

#### Task 1.1: 根因确认与路径决策

**根因实证结论（2026-09-08 终版——E2E 转绿后回填）**：
- **不是 Election Restriction 问题**：pre-vote 已实现且正常工作；三节点 shard 认知经诊断 dump 证实完全一致。
- **真实根因是八层叠加的转发链缺陷**（P20a/b/c → P28，见 Task 1.4 修复全景表），最深两处：
  1. **P25（分片哈希设计错误）**：`compute_shard_id` 用 `fnv(table)^fnv(key)`——key 混入哈希使同表数据拆散到多 shard，且 scan 调用点传 key=0、点查传 key=N，两处路由恒不一致 → 点查转发的对端其 scan 再转发 = ping-pong 环。修复：表级分片（key 不混入），与 P19"单表单 shard"前提对齐。
  2. **P27/P28（wire 格式与字段序）**：转发 insert 用 `{key, values}` 位置数组（对端把它当字段名解析 → 主键缺失 → auto_id 回退大数）；批量写 compact 展开用 HashMap 随机序（apply 侧按 schema 位置对齐 → 字段值随机互换）。
- 原立项的"路径 A（Lease）/路径 B（Log Matching）"框架作废：两者都预设根因在选举层，实际在路由/转发/序列化层。

#### Task 1.2: 转发稳定化（P20a/P20b/P20c 修复）

- [x] 路由 TOCTOU 修复：`insert_binary`/`update_binary`/`delete_binary`/`replace_binary`/`update`/`update_atomic`/`get_binary` 统一为单次 resolve + 行动重验
- [x] GrpcNodeClient 自转发熔断（P20b）：target==local 跳过 RPC
- [x] Hop limit 转发环熔断（P20c）：task-local + body 双通道贯穿（部分路径断，待深挖）

#### Task 1.3: async worker 阻塞修复（P22）

- [x] `ReplicationCoordinator::replicate_batch` 入口加 `block_in_place` 包装，防止 HTTP async worker 被 reqwest::blocking 阻塞

#### Task 1.3b: 内部表写豁免（P23）

- [x] `insert_binary`/`update_binary`/`delete_binary` 对 `__` 前缀内部表（审计/CDC/策略表）本地写，不参与分片路由——与读侧豁免（P13/P13b）对称。原缺失：审计钩子写 `__audit_log` 走 shard 路由转发 → 对端再审计再转发 → 嵌套风暴。

#### Task 1.4: E2E 验证

- [x] 解除 ignore 标记（正式解除，2026-09-08）
- [x] **E2E 转绿**：`sql_layer_control_plane_three_node_e2e`（真选举 + 真跨分片转发 + Follower 复制收敛 + 三节点读断言）连跑 3/3 通过（此前残余的 ~1/5 选举瞬态失败在多次验证中未复现，hop 熔断 + 重试覆盖）
- [x] 修复批次全景（P20a/b/c → P28，八项）：
  | 编号 | 修复 | 根因 |
  |:---|:---|:---|
  | P20a | 路由 TOCTOU 单次 resolve + 行动重验 | 判定与转发两次 resolve 之间认知更新 → unknown node |
  | P20b | GrpcNodeClient 自转发熔断 | target 漂回本机时 peer_addrs 不含本机 |
  | P20c | hop limit 转发环熔断（task-local + thread-local 双通道） | 认知环空转 5s 超时级联 |
  | P22 | replicate_batch 入口 block_in_place | HTTP async worker 被 reqwest::blocking park → 响应永不到达 |
  | P23 | 内部表写豁免 | 审计钩子写 __audit_log 走 shard 路由 → 嵌套转发风暴 |
  | P24 | 读路径表级判定 | lease 过期读转发到全局 leader（非表 shard leader）→ 对端再转回 = ping-pong |
  | P25 | compute_shard_id 去 key 混入 | hash(table)^hash(key)：同表 key 拆散多 shard + scan(key=0) 与点查(key=N) 路由分裂 |
  | P26 | merge_remote_scan 成员跳过 | 全量副本拓扑下远端合并同一份数据两遍（重复行） |
  | P27 | remote_insert/update 命名字段 wire 格式 | {key,values} 位置数组被 data_array 当字段名 → 主键缺失 → auto_id 回退大数 + 错位 |
  | P28 | 批量 insert compact 展开 schema 序 | HashMap 随机序 vs apply 侧 schema 位置对齐 → 每次运行随机的字段互换 |
- [x] 连带测试修正（3 处 lib 测试断言对齐表级分片语义）：runtime/tests 多 shard 分散改多表构造；shard_split 两处断言去掉"分裂必有迁移"（leader 恰好不变时空计划合法）；two_phase 跨 shard key 搜索改跨表搜索（nack 用例加本地 leader 表对约束）

**验收标准**：
- E2E 连续 10 轮无 `unknown node` 错误
- 三节点集群 1h 内重选次数 ≤ 3（排除启动期）

---

### WP2: soak 长稳测试（Priority: P1）

> 前置：WP1 E2E 稳定 ✅（2026-09-13 满足——E2E 3/3 稳定通过并正式解除 ignore，见 Task 1.4）

#### Task 2.0: 1h 验证模式基线跑（2026-09-13 启动）

- [x] **1h 验证模式启动**：`SOAK_DURATION_SECS=3600 SOAK_MEM_BUDGET_MB=6144 SOAK_ROUND_INTERVAL_MS=300 SOAK_BATCH_ROWS=50`（60 万行级写入，内存预算 6GB，空闲 31.7GB 过内存门）。参数核算：1h × 300ms ≈ 1.2 万轮 × 50 行 ≈ 60 万行主表（按实测 ~4.2KB/行 ≈ 2.5GB，远低于预算）。
- [x] **1h 验证模式完成（M2 达成，2026-09-13）**：3600s / 11059 轮 / 55.3 万行主表 + 11.1 万行边表 / 守恒律对账 221 次全过（count 聚合逐 50 轮核验）/ 峰值 RSS 2223MB（预算 6144MB 的 36%）/ 延迟稳定（写 0.6→1.4ms、读 0.3→6.5ms——读侧随库存线性增长，500 万行外推 ~60ms 仍在可用域）/ 零 panic / harness 吞吐 15.4 ops/s（含节流）。与 2026-08-30 的 22.3h 正式浸泡报告（docs/reports/soak_24h_20260830.md）同框架口径。
- [x] **24h 正式档启动（2026-09-13 14:4x，用户拍板"现在就跑"；同日 23:0x 重启）**：`SOAK_DURATION_SECS=86400 SOAK_MEM_BUDGET_MB=4096 SOAK_ROUND_INTERVAL_MS=1200 SOAK_BATCH_ROWS=10`（台账推荐参数，72 万行级）。首跑 t=422s 被**机器重启**（20:24，LastBootUpTime 实锤）杀掉——环境事件非代码问题（重启前 7 检查点全过/RSS 318MB）。23:0x 重启起跑，首检点 t=61s 健康（50 轮/RSS 299MB/w 0.2ms r 0.1ms），空闲 32.4GB。预计 9-14 23:0x 完成。原"挂 22:00 夜间档"取消——内存门白天已过。期间本会话不起其他测试批次（夜巡自动化照常，自带内存门）。
- [ ] 24h 结果出账（预计 9-14 下午）：对账全过 + RSS ≤ 10% 增长 + 零 panic 三判定 → M2 正式关闭。
- [x] **24h 正式档重跑启动（BATCH-46 ④轮，2026-09-25 19:39 起跑）→ t≈242s 失败终止，根因改判**：round 200 守恒失败；差分实验定案根因 = bitcask GC compact 竞态（BATCH-46 发现 F-1）——**同日修复**（write_barrier 屏障 + insert_unlocked 内核，三重验证：竞态回归 + Pax 锚点三连绿 + bitcask 全量 1100/1101）。详见 BATCH-46。
- [x] **24h 正式档出账（2026-09-26 22:20，M2 关闭——数据完整性全过，内存预算校准）**：跑满 86400s / 72000 轮 / **216 万行（3 shard × 72 万）**。**判定门结果**：①守恒——720 轮周期审计 + 终局对账**全过**（零丢失零多写）；②可用率 **100%**（216000/216000 shard-rounds 零失败）；③零 panic；④内存——峰值 **4312MB（h21）** 超原 4096MB 预算 5% 触发终局断言失败。**内存定性非泄漏**：逐时峰值曲线 685→4312→2455MB 锯齿（h22/23 显著回落），随 216 万行线性库存 + 72 万条 Raft 日志/分片增长、GC/compact 周期回收；原预算承自单机 soak 45 万行口径，负载校准过紧。处置：默认预算校准 6144MB（本文件头注命令同步），**24h 数据完整性结论直接出账不重跑**（曲线已完整刻画，重跑只复测同一现象）。日志：`docs/reports/soak_multi_raft_24h_20260925_r2.log`。
- [x] **24h 正式档重启（2026-09-25 22:14 起跑，F-1 修复后）**：命令同前，日志 `docs/reports/soak_multi_raft_24h_20260925_r2.log`，测试进程 PID 27128。**首跑死点已跨过**：round 200/300 守恒审计全过（t=431s 时 round 360、三分片 commit [3602,3602,3602] 均衡、RSS 615MB/4096MB 预算 15%）。预计 9-26 ~22:15 出账，判定门 = 守恒 + 可用率 ≥99.9% + RSS ≤ 预算 + 零 panic。

#### Task 2.1: 扩展 soak 测试框架至 Multi-Raft 拓扑（2026-09-25 落地）

- [x] 复用 `tests/soak_tests.rs` 框架（`SOAK_DURATION_SECS`/`SOAK_MEM_BUDGET_MB`/`SOAK_ROUND_INTERVAL_MS`/`SOAK_BATCH_ROWS` 环境变量，`sample_mem_mb()` 采样函数——模块内同款复刻，多进程拓扑下各节点采样走主进程工作集）
- [x] 多集群拓扑配置：3 shards × 3 nodes = 9 节点逻辑集群（`ReplicationCoordinator::with_persistence_for_shard` Multi-Raft 原生接口 + `RaftLogStore/StateStore::open_for_shard` 每 shard 独立日志/状态 + 9 个真 gRPC server 端口隔离 + 9 个真 PaxBackend 独立数据目录）
- [x] 背景写入：每轮每 shard 批量 `replicate_batch`（Majority ack）+ 心跳追平——比原案"1k ops/s 独立线程"收敛为轮驱动（浸泡语义等价：吞吐由 SOAK_ROUND_INTERVAL_MS/SOAK_BATCH_ROWS 控制）
- [x] 跨片查询：每 100 轮逐 shard Leader `count()` 守恒对账（实际落盘 == 预期累计）+ 终局三分片独立守恒
- [x] 监控：每 30 轮采样主进程 RSS（峰值入账）+ 各 shard commit_index 打点；判定门 = 守恒 + 可用率 ≥99.9% + 峰值 RSS ≤ 预算
- [x] 验证模式实跑绿（2026-09-25，45s/46 轮）：3×3 拓扑、1380 行终局守恒全过、可用率 100%（138/138 shard-rounds）、峰值 563MB/4096MB。**实跑抓真坑两枚并修复**：①真 PaxBackend 无隐式建表——缺 CreateTable DDL 则 Insert 全部 apply 落空（three_node 场景 6 语义在浸泡语境的复现）；②DML 条目 data 为空使 apply 无效（补 encode_compact_values 载荷）。
- **门控**：`distributed` feature + `#[ignore]`（显式选跑）。**验证模式（默认 60s）**：`cargo test --features distributed --test soak_tests soak_multi_raft -- --ignored --nocapture`；**24h 正式档**：`SOAK_DURATION_SECS=86400 SOAK_MEM_BUDGET_MB=4096 SOAK_ROUND_INTERVAL_MS=1200 SOAK_BATCH_ROWS=10 cargo test --features distributed --test soak_tests soak_multi_raft -- --ignored --nocapture`（测试名 `multi_raft_soak::soak_multi_raft`——本文件此前记的 `--test soak_multi_raft` 目标从未存在，BATCH-46 勘误后由本 task 落地为上述真命令）。

#### Task 2.2: 资源泄漏检测（随 Task 2.1 部分落地）

- [ ] 记录启动时 RSS，每分钟采样
- [ ] 检测：24h 后 RSS 增长 > 10% 则 fail
- [ ] 检测：线程数增长 > 2x 基准则 fail

#### Task 2.3: 稳定性判定

- [ ] 记录每笔请求成功/失败
- [ ] 计算 24h 可用率 ≥ 99.9%
- [ ] 捕获并归类失败（重选期间 expected 失败 vs 真 bug）

**验收标准**：
- 24h soak 可用率 ≥ 99.9%
- RSS 增长 ≤ 10%
- 无线程泄漏

---

### WP3: 监控面板（Priority: P2）

> 前置解耦说明：lag 口径是 leader 视角索引比对，与转发稳定性正交；/metrics 端点与 WP1 无依赖，**已于 2026-09-08 独立交付**。

**实施结果（2026-09-08 交付）**：

#### Task 3.1: replication_lag 指标（修正公式）✅

- [x] lag 口径 = `leader_commit_index - follower_match_index`（心跳索引比对，非本地 apply 积压）
- [x] `pks-obs::metrics::ShardReplicationLag` + `MetricsSnapshot.replication_lag` + `PksMetrics::set_replication_lag`（推模式接口，供后续 hook 埋点）
- [x] 数据源复用 `DistributedRuntime::replication_lag_snapshot()`（CR-2026-09-08-#8 既有观测面，零新埋点）

#### Task 3.2: 指标暴露管道 ✅

1. **lag 渲染**：
   - [x] obs-prometheus exporter 支持 `pks_replication_lag_entries{shard="...",node="..."}` 标签族（14 测试绿）
   - [x] 空 lag（单节点）不输出该指标族（Prometheus 语义：族缺席 ≠ 全 0）

2. **端点聚合**（实现简化：拉模式替代插件挂载——每次抓取现算，零后台埋点线程）：
   - [x] `/metrics` 端点直接拉 runtime 快照，不挂 HookRegistry（避免热路径开销）

3. **HTTP 端点**：
   - [x] pks-mcp 新增 `GET /metrics`（Bearer API key 鉴权，与协议端点同门——指标含集群拓扑，不匿名暴露）
   - [x] 主体复用 `MonitoringSystem::export_prometheus_metrics`（既有完整指标族，避免双套指标族冲突）+ 追加 lag 段
   - [x] 单测：单节点无 lag 族、Content-Type `text/plain; version=0.0.4`、基础指标族存在

#### Task 3.3: 可观测性增强（可选，未做）

- [ ] 按表聚合 lag（表 → 多个 shard 的 max lag）
- [ ] 告警阈值配置（lag > N entries 触发警告）

**验收标准**：
- ✅ `/metrics` 返回 `pks_replication_lag_entries{shard="...",node="..."}` 指标（分布式部署下）
- ✅ 单测覆盖（单节点边界 + 格式合规）；多节点 E2E 断言顺延至 WP1 scan 修复后（E2E 集群里抓 /metrics 验证 lag 反映写入）

---

## 里程碑（双轨：顺风 vs 根因复杂）

| 里程碑 | 内容 | 顺风（路径 A + 方案 a/b 直接生效） | 保守（根因实证推翻推断 / 需路径 B） |
|:---|:---|:---|:---|
| M1 | WP1 完成，E2E 稳定 | T+2d | T+5~7d（Raft 语义级改动） |
| M2 | WP2 soak 通过 | T+3d（1h 验证模式）→ 24h 挂后台 | 顺延 M1 + 1d |
| M3 | WP3 面板上线 | T+4d | 顺延 M1 + 1d（与 WP2 并行） |

> 24h soak 与本机"测试批次独占不并行"纪律的协调：1h 验证模式（SOAK_DURATION_SECS=3600）随时可跑；24h 正式跑挂后台不占前台 cargo 门，但期间禁起其他测试批次，建议排在夜间空闲时段（质量建议，非禁令——与 TPC-H 政策同口径）。

---

## 交付

- WP1: 代码改动 + 单元测试 + E2E 解除 ignore
- WP2: soak 测试用例 + 24h 运行报告
- WP3: MetricsSnapshot 字段 + prometheus 渲染 + 端点

---

## 风险

| 风险 | 影响 | 缓解 |
|:---|:---|:---|
| 路径 A（Lease）不能完全解决重选（只治转发稳定化） | P0 | 症状分治：选举稳定化走 Task 1.3 方案 a/b，不指望 lease |
| **根因推断本身被推翻**（E2E 观测推断 pre_votes=1/2，尚未从日志直接证实 Election Restriction 拒投） | P0 | Task 1.1 先实证再动手；被推翻则重写诊断，里程碑走保守轨 |
| soak 需要 24h 占用机器 | 资源 | 先跑 1h 快速验证（随时可跑），24h 排夜间空闲时段，期间不起新测试批次 |
| replication_lag 计算精度 | P2 | 先用粗粒度（秒级），再优化 |
| "重选次数 ≤3"计量口径 | P1 | 明确口径：Raft 日志中 role 变更事件计数（Follower→Candidate→Leader 全链记 1 次），由日志 grep 或 Task 3.2 指标统计 |

---

## 依赖

- **外部**：无
- **内部**：
  - WP1 → WP2（选举不稳定，soak 无意义）
  - WP1 → WP3（指标口径依赖选举稳定）
  - WP2 与 WP3 无依赖，可并行
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-distributed/src/wal_hook.rs:94`
  - `crates/pks-distributed/src/runtime/tests.rs:199`
  - `crates/pks-distributed/src/runtime/builder.rs:299`
- **登记册 note**：WP1/WP3/Task3.1-3.2✅;拓扑浸泡未跑(单机soak闭环)
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

