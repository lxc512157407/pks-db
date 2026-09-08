# PKS-DB 上线前代码质量审查报告（2026-09-08 修复验收后终态）

> 审查时间：2026-09-06（首次）→ 2026-09-07（向量正确性补记）→ **2026-09-08（修复验收，本文档重组）**
> 审查方式：100% 源码静态审查（grep + Read）；2026-09-08 按 AUDIT-SOP 对全部"已修复"声明逐条验收
> （grep 调用链 + 亲自读码锚定，子代理结论仅作线索、全部经主 agent 亲手复核）

> **验收结论**：33 条"已修复"声明中 30 条验收通过——已从本文档删除，不再在此重复记录；
> 溯源以源码内处置注释（`CR-2026-09-06-*`、`E1–E5`、`BATCH*`）与 git 历史为准。
> 验收判定的 2 条未闭环项（install_ok 解码掩蔽 / raft_log entry_len 无上限）与新发现的
> P7（并发复制乱序误报）均已于 **2026-09-08 当日修复**（处置注释 `CR-2026-09-08-P1` /
> `-P2` / `-P7`，回归全绿），从清单移除。剩余 4 条：P3（预留能力配套债务，零当前影响）/
> P4（unsafe 存量）/ P5（混沌矩阵，install 盲区已补）/ P6（内存模式边界）。
> 上线判断：单机/嵌入式可上线；分布式可用（带条件）——条件即 P5/P6（P3 为 Multi-Raft
> 生产化时的前置架构决策，当前无影响）。

> **验收局限声明（AUDIT-SOP §1）**：修复执行方与验收方同为 ZCode Agent 会话，未具第二人。
> 已按 SOP §1.1 换帽子专职证伪：对 2 条"未闭环"判定做过反例推演（判定成立后当日修复，
> 见附录 A-1），对全部删除条目逐条亲手 grep 锚定后才删除。

---

## 一、未处理问题清单

| # | 级别 | 问题 | 位置 | 说明 |
|:---|:---:|:---|:---|:---|
| P3 | 🟡 | per-shard leader 认知缺位——RemoteShardBackend 无 shard 维度（**Multi-Raft 预留能力的配套债务，当前零生产影响**） | `crates/pks-distributed/src/remote_backend/routing.rs:264-287` vs `crates/pks-engine/src/builder.rs:1087-1091` | 2026-09-08 验收新发现并完成定性调查：①路由认知（`update_known_leader`/`is_local_leader`）均无 shard 参数，只服务默认 coordinator（shard 0）；②Multi-Raft 写分发（wal_hook C3）直接调 `coordinator.replicate_batch`，不经该路由认知；③**`register_shard_coordinator` 全仓零调用方（含测试）**——per-shard coordinator 从未被注册，Multi-Raft 分发是预留能力。当前零影响。**设计要点（Multi-Raft 生产化前置）**：RemoteShardBackend 增加 `per_shard_leader: Mutex<HashMap<ShardId, (NodeId, u64)>>` 认知表；注册点在 runtime/background.rs per-shard 循环补路由回调（需把 backend 引用传入 runtime 装配，或经回调槽解耦，同 leader_change_hooks 先例）；工作量约 1 天接线 + 多分片路由测试。生产化立项时一并决策写路径语义（per-shard 路由表 vs per-shard backend 实例化） |
| P4 | 🟡 | unsafe 存量未动（FFI/SIMD 集中，分域盘点+抽验 2026-09-08） | 全仓 | 非测试代码粗分：pks-gpu 94（Vulkan FFI）/ pks-crypto 84（SIMD）/ pks-storage 44 / pks-vector 19 / pks-bitcask 19 / pks-common 8 / src 8，合计 ~276（与原口径 278 吻合）。**GPU+Crypto 占 64%**——FFI/SIMD 本质 unsafe。抽验最小域 pks-common 全部 8 处：value.rs `from_utf8_unchecked` 有内部不变式论证（SmallStr），SIMD 4 处有 `is_x86_feature_detected!` 运行时门禁——**全部为必要/有纪律 unsafe，零可替代项**。全清为长期工程且 SOP 要求先出负载证据，维持不动 |
| P5 | 🟡 | 跨进程/跨机混沌矩阵未补（本仓内第一、二刀已完成；跨进程基建有先例且环境已验证） | plan41 #24 队列 | 已覆盖：分区/崩溃重启/成员变更 + 快照安装失败感知（场景 4，CR-2026-09-08-P1 回归锚）+ **混沌注入（场景 5 `chaos_drop_delay_final_convergence`：20% 丢包+30% 延迟+5% 重复下 12 条写经"客户端重试 ∥ 心跳追赶"最终收敛，多数派语义与无丢失断言通过，2026-09-08）**。场景 5 同时**实证了 P6 边界**：丢包缺口只能靠心跳追赶补齐，内存模式 Leader 无日志可回读、缺口永不能补。**跨进程部分（2026-09-08 环境验证 + 实跑）**：WSL2 先例完整（wsl_two_process_tests 2 节点 + wsl_three_node_tests 3 节点，含分区/选举/多数派切换场景，Windows 编排 + WSL 内真进程真 TCP，环境门控自动 SKIP）；本机 Ubuntu-22.04 + cargo 1.98.0 可用，WSL 侧 raft-node 已完成首次构建（344s，含全量编译）并实跑 wsl_two_process_tests：**跨进程选举 + Majority 复制链路实证工作**（`two_process_election_and_replication` 首跑冷启动超 30s 探针窗口超时、复跑绿——/mnt 9P 挂载冷 IO 所致，属环境 flaky 非产品问题；后续增量跑约 5 分钟）。真缺口 = 跨进程场景的混沌注入（进程间 GrpcTransport 无 FaultyTransport 包装层；路径：WSL 内 tc netem 或 raft-node transport 层加注入开关） |
| P6 | 🟡 | 内存模式 Follower 追赶为已知降级边界 | `replication/election.rs:301-337` | FollowerCatchUp2 追赶条目仅持久化模式可携带（从 RaftLogStore 读取）；生产必用 with_persistence 模式（上线条件）。2026-09-08 已加可观测性：落后 peer 在内存模式下触发 debug 级日志（`CR-2026-09-08-P6`，热路径不刷屏，生产持久化模式下不可达）；场景 5 亦实证了该边界的实际影响（丢包缺口在内存模式不可恢复） |

---

## 二、保留勿动（已验证正确的组件，防止重构破坏）

| 组件 | 位置 | 为什么是对的，不要动 |
|:---|:---|:---|
| TxnTableLock 锁中毒恢复 | `crates/pks-executor/src/table_lock.rs:82-84,108-111` | std Mutex + `unwrap_or_else(\|e\| e.into_inner())` 是**有意设计**：文件头 :17-23 注明因借用生命周期弃用 parking_lot（原修复台账"parking_lot 修复"表述不准，实为中毒恢复）。勿按台账"好心迁移"成 parking_lot，会破坏借用生命周期设计 |
| send_gate 串行化 | `crates/pks-storage/src/wal/group_commit.rs:153-177` | LSN 分配+checksum+send 全程门内；write/write_async/write_batch_async/write_batch_sync 四入口全部收敛到 allocate_and_enqueue，2026-09-08 逐一核对无绕行 |
| crash_recovery C4 终态顺序 | `crates/pks-bitcask/src/bitcask_backend/crash_recovery.rs:86-117` | 只 finalize 全部 undo 成功的事务（txn_ids_done），失败保持 pending + Err 上抛拒绝启动（open.rs:276-279）。原 §4.5"undo 失败事务被标终态"指控已不成立；该修复（CR-2026-09-06-C4）当年未登台账，此处补记 |
| net_guard fail-closed 链 | `crates/pks-obs/src/net_guard.rs` | 文本层 → parse 金标准（zone-id 剥离 :286）→ DNS 逐 IP 复检失败即拒（:343-363）；4 个回归测试固化语义（:585-615） |

---

## 附录 A：验收方法与勘误

### A-1 验收与修复记录（2026-09-08 全天）
子代理（3 并行）初筛 35 条声明 → 主 agent 逐条亲手 grep/读码复核 → 保留项专职证伪
（2 条未闭环判定成立后当日修复，源码处置注释 `CR-2026-09-08-P1`/`-P2` + 新增单测为准）
→ 已验收/已修条目删除（溯源转由源码处置注释与 git 历史承担）。

后续处理批（同日）：
- **P1 闭环 E2E**：three_node 新增场景 4（坏快照→`install_ok=false` 经真 gRPC 传回，
  旧掩蔽实现下此断言必炸）；三节点 4 场景全绿（6.75s）。
- **P5b 次生修复**（排查 P7 时带出）：`w3c_trace.rs` `new_span_id` 字节端错误——
  `seq.to_be_bytes()[..4]` 取的是 seq **高** 32 位（seq < 2^32 恒 0），span-id 退化为
  "时间戳高 32 位 + 全零"，约 4.3 秒窗口内全部碰撞（`span_ids_are_unique_within_process`
  100 个 span 仅 1 个唯一即此根因）；改取低 32 位（`to_be_bytes()[4..]`），w3c_trace
  10 测试全绿。docstring 意图本就是"低 32 位"——注释对、实现错。
- **P7 归属判定 → 当日根因修复**：git worktree 检出 HEAD 基线复跑同样失败确证
  pre-existing 后，继续排查根因——并发 `replicate_batch` 各自分配连续 index 后
  并行直发，后批先到被 Follower E4c 空洞防御拒绝，per-peer 重试只重发本批条目
  （E4b 正确放弃补不了前驱缺失）→ 单次写误报"未达多数派（1/2）"。修复：
  `replication_gate`（`CR-2026-09-08-P7`）罩住 replicate_batch 全程（**必须从
  Phase 1 index 分配之前获取**——若在分配后排锁，锁序与 index 序仍可交错；
  该教训经 9/10 → 18/20 → 40/40 三轮实测对比确认）。生产攒批路径单线程串行
  调用，不受影响；并发调用方语义变为串行复制（Raft 正确性优先）。
  pks-distributed lib 全量 **217 passed / 0 failed**（该测试转绿后历史首次全绿）。

后续处理批 2（同日，P5 第二刀 / P6 可观测性 / P4 盘点）：
- **场景 5 混沌注入**：20% 丢包 + 30% 延迟 + 5% 重复下 12 条写，验证"客户端有限
  重试 ∥ 心跳追赶"的最终收敛（丢包致个别 Err 是 Raft 正确语义，非缺陷）。
  排查中**实证 P6 边界**：丢包缺口只能靠心跳追赶补齐，内存模式 Leader 无日志
  可回读 → 缺口永不能补（首版场景在内存模式下 5 次重试全败即此因）；改用
  持久化 Leader 后绿。三节点 5 场景全绿（8.36s）。
- **P6 可观测性**：send_heartbeat 对"落后 peer + 内存模式"加 debug 日志
  （`CR-2026-09-08-P6`），区分正常空心跳与真降级。
- **P4 分域盘点**：非测试粗分 ~276 处（gpu 94 / crypto 84 / storage 44 /
  vector 19 / bitcask 19 / common 8 / src 8），GPU+Crypto 占 64%，与原口径 278 吻合。
- **P4 抽验 + P3 设计要点 + P5 跨进程环境验证**：pks-common 8 处 unsafe 全数必要
  （UTF-8 不变式论证 / SIMD 运行时门禁），零可替代项；storage 抽验为 SIMD（必要）
  + `get_unchecked` 热路径微优化（可替代但需 benchmark 佐证，SOP 性能改动纪律）。
  P3 per-shard leader 表设计要点写入清单行（Multi-Raft 生产化前置）。
  **P5 跨进程实跑**：P7 gate 影响面补回归——distributed 全部 7 个集成测试 target
  全绿；发现 raft-node.rs HTTP handler 为每请求并发调 replicate_batch（gate 对
  跨进程场景必要）。WSL 侧完成 raft-node 首次构建并实跑 wsl_two_process_tests
  （2 绿 + 1 冷启动超时复跑绿）——跨进程选举 + Majority 复制链路实证工作。

回归口径（终态）：`cargo check --lib` 0 错误；pks-distributed **lib 217 + 全部 7 个
集成测试 target 全绿**（failpoints 3 / hlc_proptest 4 / partition_injection 3 /
reconciliation 1 / three_node 5 / two_node 3 / wal_divergence 3）。
P7 gate 影响面完整性核查：`replicate_batch` 生产调用方共 3 处——wal_hook 攒批
（单线程串行，gate 无感）+ **raft-node.rs:289 HTTP handler（每请求并发——gate 对
跨进程多客户端并发写场景正是必要保护）** + 测试。
本轮改动文件：replicate.rs / replication/{mod,replicate}.rs（P7）+ w3c_trace.rs +
proto.rs + raft_log/{store,tests}.rs + election.rs（P6）+
tests/three_node_cluster_tests.rs（场景 4/5）+ 本文档；未触碰同事 WIP。
行号以 2026-09-08 工作区为准，会漂移，引用前重新锚定。

### A-2 假绿陷阱入档（复现 §9.6 教训）
proto.rs / grpc_transport 均被 `#![cfg(feature = "distributed")]` 门控，
`cargo test -p pks-distributed --lib` 默认**不编译**该模块——proto 测试必须
`--features distributed`，否则 0 命中假绿（与 §9.6 vector-search 假绿同型）。

### A-3 勘误
出自用户级环境记录，非本报告内容：hash `22bd43f4` 不存在，
aeris O(n³) 修复实为 `40fd2901`。

---

*审查：2026-09-06（ZCode 主 agent + 6 子代理）｜修复：2026-09-06 → 09-07｜验收与重组：2026-09-08*
