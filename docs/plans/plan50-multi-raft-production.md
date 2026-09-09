# Plan50: Multi-Raft 生产化三件套——P20 选举稳定化 / soak 长稳 / 监控面板

## 背景

2026-09-07/08 两天完成了 Multi-Raft 链路从零建立（引擎层 + 控制面生产形态）和 16 个真 bug 修复，但跨分片转发的完整稳定性仍未达成。

### P20 根因诊断（已在 E2E 测试中验证）

**现象**：跨分片写入/查询在部分节点当选后反复重选，日志出现 `unknown node` 拒绝转发。

**根因**：
1. **数据分布不均 + Election Restriction**：users_cp 表的 WAL 日志只写入部分节点（写入 leader），持旧日志的节点根据 Raft Election Restriction（只投票给日志最新的候选人）拒绝投票。当选者随数据分布漂移，导致频繁重新选举。
2. **跨节点认知互指**：per-shard 动态认知（每个 shard 独立追踪 leader）形成转发链——节点 A 认知 B 是某 shard 的 leader，向 B 转发；B 认知 C，C 认知 A，形成环。
3. **转发目标竞态**：判定阶段 resolve 到节点 X，行动阶段 X 已被心跳更新为本机当选，行动时走本地路径但返回 unknown node。

**两候选修复路径**：
- 路径 A：**Leader Lease 期间沿用静态分配**：任期内的 leader 身份在 lease 窗口内稳定，转发用静态 shard→node 映射而非动态认知。
- 路径 B：**Log Matching 验证后追加同步**：每个 AppendEntries 响应携带 term/matchIndex，收到多数派确认后强制同步其他节点的 shard leader 认知。

路径 A 改动面小（只在转发层加 lease 检查），路径 B 语义更正确（真正解决数据分布问题）。建议先走 A 快速见效，再评估是否需要 B。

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
- **无 replication_lag 指标**——无法观测分片同步状态

**目标**：
- 新增 `replication_lag_ms` 指标到 MetricsSnapshot
- 按 shard 聚合（shard_id → lag）
- 在 obs-prometheus 插件暴露 `/metrics` 端点

## 方案

### WP1: P20 选举稳定化（Priority: P0）

#### Task 1.1: 根因确认与路径决策

- [ ] 读取 Raft 日志，确认 Election Restriction 触发时的 term/logIndex 分布
- [ ] 决策：走路径 A（Lease）还是路径 B（Log Matching）
- [ ] 在本文档更新决策结论

#### Task 1.2: 路径 A 实现（Leader Lease）

- [ ] 在 `ShardRouter` / `RemoteShardBackend` 加 `leader_lease_until: Option<Instant>` 字段
- [ ] 收到 AppendEntries majority 后设置 lease（默认 5s，可配）
- [ ] 转发前检查 lease：有效则走静态映射，无效则走动态 resolve
- [ ] 单元测试：lease 过期后动态 resolve，lease 有效期间跳过

#### Task 1.3: 路径 B 实现（如需）

- [ ] 在 AppendEntries 响应中携带 term/matchIndex
- [ ] 在 apply 模块维护 shard→leader 映射表
- [ ] 收到多数派确认后主动推送同步消息给落后节点
- [ ] 单元测试：日志追赶后的认知同步

#### Task 1.4: E2E 验证

- [ ] 解除 `tests/distributed_sql_control_plane_e2e.rs` 的 `#[ignore = "blocked: P20"]`
- [ ] 连续 10 轮跨分片写入/查询无 unknown node
- [ ] 评估：是否需要 24h soak 前置

**验收标准**：
- E2E 连续 10 轮无 `unknown node` 错误
- 三节点集群 1h 内重选次数 ≤ 3（排除启动期）

---

### WP2: soak 长稳测试（Priority: P1）

> 前置：WP1 E2E 稳定

#### Task 2.1: soak 测试框架

- [ ] 在 `tests/soak_multi_raft.rs` 实现：
  - 3 节点集群（同一进程内 multi-raft）
  - 背景线程持续写入（1k ops/s）
  - 前景线程周期性查询（10 ops/s）
  - 监控线程记录内存/线程数

#### Task 2.2: 资源泄漏检测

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

> 前置：WP1 选举稳定化后指标口径稳定

#### Task 3.1: replication_lag 指标设计

- [ ] 在 `crates/pks-obs/src/metrics.rs` 新增 `replication_lag_ms: HashMap<String, u64>`（shard_id → lag）
- [ ] 在 `pks-distributed` 的 replicate 模块计算 lag：
  - `last_applied_index` - `committed_index`（本地）
  - leader→follower 同步 lag（通过 AppendEntries 响应延迟）

#### Task 3.2: 指标聚合端点

- [ ] 在 `plugins/obs-prometheus/src/exporter.rs` 渲染 `replication_lag_ms`
- [ ] 格式：`pks_replication_lag_ms{shard="shard_0"} 123`
- [ ] 在 MCP server 的 `/metrics` 路由暴露

#### Task 3.3: 可观测性增强（可选）

- [ ] 按表聚合 lag（表 → 多个 shard 的 max lag）
- [ ] 告警阈值配置（lag > 5s 触发警告）

**验收标准**：
- `/metrics` 返回 `pks_replication_lag_ms{shard="..."}` 指标
- 手动写入后 lag 在 1s 内反映

---

## 里程碑

| 里程碑 | 内容 | 预期完成 |
|:---|:---|:---|
| M1 | WP1 完成，E2E 稳定 | T+2d |
| M2 | WP2 soak 通过 | T+3d |
| M3 | WP3 面板上线 | T+4d |

---

## 交付

- WP1: 代码改动 + 单元测试 + E2E 解除 ignore
- WP2: soak 测试用例 + 24h 运行报告
- WP3: MetricsSnapshot 字段 + prometheus 渲染 + 端点

---

## 风险

| 风险 | 影响 | 缓解 |
|:---|:---|:---|
| 路径 A（Lease）不能完全解决重选 | P0 | 预留路径 B 方案 |
| soak 需要 24h 占用机器 | 资源 | 先跑 1h 快速验证，再跑 24h |
| replication_lag 计算精度 | P2 | 先用粗粒度（秒级），再优化 |

---

## 依赖

- **外部**：无
- **内部**：
  - WP1 → WP2（选举不稳定，soak 无意义）
  - WP1 → WP3（指标口径依赖选举稳定）
  - WP2 与 WP3 无依赖，可并行
