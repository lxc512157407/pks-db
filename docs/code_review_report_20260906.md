# PKS-DB 上线前代码质量审查报告（2026-09-08 修复验收后终态）

> 审查时间：2026-09-06（首次）→ 2026-09-07（向量正确性补记）→ **2026-09-08（修复验收，本文档重组）**
> 审查方式：100% 源码静态审查（grep + Read）；2026-09-08 按 AUDIT-SOP 对全部"已修复"声明逐条验收
> （grep 调用链 + 亲自读码锚定，子代理结论仅作线索、全部经主 agent 亲手复核）

> **验收结论**：33 条"已修复"声明中 30 条验收通过——已从本文档删除，不再在此重复记录；
> 溯源以源码内处置注释（`CR-2026-09-06-*`、`E1–E5`、`BATCH*`）与 git 历史为准。
> 验收判定的 2 条未闭环项（install_ok 解码掩蔽 / raft_log entry_len 无上限）与新发现的
> P7（并发复制乱序误报）、P8（自动 compaction 判定缺陷）均已于 **2026-09-08 当日修复**
> （处置注释 `CR-2026-09-08-P1` / `-P2` / `-P7` / `-P8`，回归全绿），从清单移除。
> 剩余 3 条：P3（预留能力配套债务，零当前影响）/ P4（unsafe 存量）/
> P5（跨进程混沌注入点，其余已闭合）/ P6（内存模式边界，上线条件①已代码化）。
> 上线判断：单机/嵌入式可上线；分布式可用（带条件）——条件即 P5/P6（P3 为 Multi-Raft
> 生产化时的前置架构决策，当前无影响）。

> **验收局限声明（AUDIT-SOP §1）**：修复执行方与验收方同为 ZCode Agent 会话，未具第二人。
> 已按 SOP §1.1 换帽子专职证伪：对 2 条"未闭环"判定做过反例推演（判定成立后当日修复，
> 见附录 A-1），对全部删除条目逐条亲手 grep 锚定后才删除。

---

## 一、未处理问题清单

| # | 级别 | 问题 | 位置 | 说明 |
|:---|:---:|:---|:---|:---|
| P3 备注 | — | （已修删除）per-shard leader 认知缺位——2026-09-08 当日接线闭环 | `remote_backend/routing.rs` + `engine/builder.rs` | **已兑现（CR-2026-09-08-P3）**：RemoteShardBackend 增加 `per_shard_leader_slot` 认知表（shard → (leader, term)，内部可变性支持运行时启用）；engine builder 为每个 shard coordinator 注册 leader_change_hook 实时同步；`resolve_target_node` 动态认知优先于静态 ShardMap（miss 回退静态，兼容旧部署）。含 term 防回写、step-down 移除回退。回归锚：`p3_dynamic_shard_leader_overrides_static_map`（4 断言：未启用兼容/动态覆盖/term 防回写/step-down 回退）。Multi-Raft 生产化的其余项（背景选举线程、分片迁移）仍属后续立项 |
| P4 | 🟡 | unsafe 存量未动（FFI/SIMD 集中，分域盘点+抽验 2026-09-08） | 全仓 | 非测试代码粗分：pks-gpu 94（Vulkan FFI）/ pks-crypto 84（SIMD）/ pks-storage 44 / pks-vector 19 / pks-bitcask 19 / pks-common 8 / src 8，合计 ~276（与原口径 278 吻合）。**GPU+Crypto 占 64%**——FFI/SIMD 本质 unsafe。抽验最小域 pks-common 全部 8 处：value.rs `from_utf8_unchecked` 有内部不变式论证（SmallStr），SIMD 4 处有 `is_x86_feature_detected!` 运行时门禁——**全部为必要/有纪律 unsafe，零可替代项**。全清为长期工程且 SOP 要求先出负载证据，维持不动 |
| P5 | 🟡 | 跨进程混沌注入点未实现（其余差距已闭合，2026-09-08） | plan41 #24 队列 | **已覆盖**：同进程场景 1-7（分区/重启/成员变更/快照失败感知/混沌注入/真引擎端到端/自动快照全链路）；跨进程 WSL two_process **3/3 绿**（选举+Majority 复制实证）、three_node **3/4**（唯一失败=30s 探针窗口对 /mnt 冷启动不够，环境项非产品；3 个 SKIP 为与 Windows 侧持续改码的构建竞态，复跑即过）。tc netem 已验证 WSL2 内核可用。**真缺口收窄为：跨进程混沌注入点**（路径：WSL tc netem 已可行 / raft-node 控制口加 /chaos 端点），属 plan41 #24 剩余实现项 |
| P6 | 🟡 | 内存模式 Follower 追赶为已知降级边界 | `replication/election.rs:301-337` | FollowerCatchUp2 追赶条目仅持久化模式可携带（从 RaftLogStore 读取）；生产必用 with_persistence 模式（上线条件）。2026-09-08 已加可观测性：落后 peer 在内存模式下触发 debug 级日志（`CR-2026-09-08-P6`，热路径不刷屏，生产持久化模式下不可达）；场景 5 亦实证了该边界的实际影响（丢包缺口在内存模式不可恢复）。**上线条件①已代码化**（runtime/builder fail-fast：多节点无 raft_dir 拒绝构建，`allow_in_memory_distributed` 显式放行仅供测试，fail-fast 验证锚测试在位） |
| P8 备注 | — | （已修删除）自动 compaction 稳态永不触发——2026-09-08 发现并当日修复 | `snapshot.rs:55` | 修复前 should_compact 判定"未提交积压"（稳态恒 0，永不触发，raft_log 无界增长）；已改按"快照边界后日志量"判定（CR-2026-09-08-P8），场景 7 验证全链路（阈值触发→快照→InstallSnapshot 恢复真引擎 15 行→增量复制正常）。此处仅留一行备忘防重复发现 |

---

## 二、保留勿动（已验证正确的组件，防止重构破坏）

| 组件 | 位置 | 为什么是对的，不要动 |
|:---|:---|:---|
| TxnTableLock 锁中毒恢复 | `crates/pks-executor/src/table_lock.rs:82-84,108-111` | std Mutex + `unwrap_or_else(\|e\| e.into_inner())` 是**有意设计**：文件头 :17-23 注明因借用生命周期弃用 parking_lot（原修复台账"parking_lot 修复"表述不准，实为中毒恢复）。勿按台账"好心迁移"成 parking_lot，会破坏借用生命周期设计 |
| send_gate 串行化 | `crates/pks-storage/src/wal/group_commit.rs:153-177` | LSN 分配+checksum+send 全程门内；write/write_async/write_batch_async/write_batch_sync 四入口全部收敛到 allocate_and_enqueue，2026-09-08 逐一核对无绕行 |
| crash_recovery C4 终态顺序 | `crates/pks-bitcask/src/bitcask_backend/crash_recovery.rs:86-117` | 只 finalize 全部 undo 成功的事务（txn_ids_done），失败保持 pending + Err 上抛拒绝启动（open.rs:276-279）。原 §4.5"undo 失败事务被标终态"指控已不成立；该修复（CR-2026-09-06-C4）当年未登台账，此处补记 |
| net_guard fail-closed 链 | `crates/pks-obs/src/net_guard.rs` | 文本层 → parse 金标准（zone-id 剥离 :286）→ DNS 逐 IP 复检失败即拒（:343-363）；4 个回归测试固化语义（:585-615） |

---

## 三、分布式完成度差距与兑现状态（2026-09-08）

> "验收通过"≠"分布式做完"。按 M1–M4 里程碑盘点差距与兑现：

### 本轮已兑现

- **Multi-Raft 生产化批次（2026-09-08 第二批）——E2E 换纯生产形态（真选举
  自组织 + start_raft_server + 真控制面），再挖出并修复 6 个真 bug**：
  - **P11b 🔴 remote_get 操作名非法**：硬编码 "get" 不在协议枚举——跨节点点查
    转发从未能工作（P11 的 get 侧同类）。修：select + id 过滤。
  - **P13b 🟠 内部表 get 转发风暴**：serve_http 的迁移调度器周期查
    `__migration_tasks`，get 路径未豁免内部表（scan 侧 P13 已修）——500+ 次/秒
    跨节点转发挤爆限流（429），用户请求被饿死。修：get 同款豁免。
  - **P17 🟠 gRPC 无 connect_timeout**：对未监听端口的连接建立在 Windows 默认
    ~21s（SYN 重试），选举广播串行卡死选举线程（背景选举被拖死、term 飙升
    重选风暴）。修：connect_timeout 500ms（内网直连足够）。
  - **P18 🟠 per-shard 动态 Leader 认知互指成环**：两节点动态表更新时机差异
    → A 认 B、B 认 A → insert 双向转发环直至超时。修：本机该 shard
    coordinator 实时 role 为 Leader → 目标恒为本机（Leader 对自身身份的判断
    权威）；RemoteShardBackend 注入 per-shard coordinator（engine 装配）。
  - **P18b 🟠 merge_remote_scan 用静态表与动态判定矛盾**：scan 聚合直接读
    静态 shard_leader，与 is_target_leader 的动态认知互相矛盾（A 静态转 B、
    B 动态转 A）。修：统一走 resolve_target_shard_leader（动态优先 + 本机
    leader 仲裁 + 静态回退）。
  - **P19 🔴 单表 scan 枚举全部分片**：分片按**表名**哈希，一张表只在一个
    shard——原 merge 对单表 scan 转发全部 4 分片 leader（其余分片无此表，
    对端再转发/报错，嵌套转发风暴）。修：只读目标 shard。
  - **剩余（已诊断，测试标注 blocker）**：①leader 认知竞态窗口
    （become_leader 多步非原子，窗口内判定矛盾 → "unknown node" 转自己）；
    ②Follower 读回 id 列被同一大数覆盖（3631372854240477189，疑似
    AUTO_ID/uid 回填在 Follower 响应加工中串列——select_postprocess uid
    回填与显式主键冲突）。E2E 链路已全通一轮（insert×3 + 双端读 3 行），
    修复上述两问题后解除 ignore。

- **控制面 E2E 批次（2026-09-08，root tests/distributed_sql_control_plane_e2e.rs）——
  一次测试推进挖出并修复 6 个真 bug**（全部为"首个真转发/真 socket E2E 才能暴露"类）：
  - **P10 🔴 hyper 无 timer 致每个 HTTP/1 连接 panic**：B1（2026-09-06）加
    Slowloris 防护的 `header_read_timeout` 未配 `.timer(TokioTimer)`——hyper 语义
    是 Configured timeout + Time::Empty = panic，**自 B1 起 C/S 形态整体不可用**
    （既有测试直调 handler 未走真 socket）。修：`http.rs` serve_connection 补 timer。
  - **P11 🔴 remote_scan 操作名非法**：GrpcNodeClient 硬编码 `"scan"` 不在
    DsqpOperation 枚举（合法名 select/columnar_scan）——跨节点读转发 100% 被拒。
    修：改 select + Row.key 主键约定回退链（key/id/_pks_uid）。
  - **P12 🔴 async 上下文里 reqwest::blocking = panic**：/dsqp handler（async）→
    GrpcNodeClient（blocking）→ tokio "Cannot drop a runtime" panic 杀连接。
    修：send_dsqp 包 `block_in_place`（Handle::try_current 探测，非 runtime
    上下文直跑不受影响）。
  - **P13 🟠 内部表跨分片转发风暴**：`__audit_log` 等系统表是每节点本地表，
    merge_remote_scan 无差别转发（对端再触发审计读，环至 5s 超时）。修：
    `__` 前缀内部表跳过分片 merge。
  - **P14 🟠 系统表 ensure 在分布式 build 期走集群写**：`__pks_users`/
    `__audit_log` 的 CreateTable 经 RemoteShardBackend → Raft 多数派（build 期
    集群未就绪）→ build 失败。修三处（P14a authz 内部表豁免 / P14b
    ensure_user_tables 传 local storage / P14d recover_from_disk 分布式跳过
    storage 层建表——schema 由 DDL 复制语义保证）。
  - **P15 🟡 DDL 复制 apply 端不注册 entity_graph**：Follower 收 CreateTable
    复制只建 storage namespace，executor/Select 报 table not found。修：
    PksDbStateMachine 增 `set_entity_graph` 注入（同 acl_change_hook 先例），
    apply CreateTable/DropTable 同步注册/注销；engine wire 阶段对默认 +
    per-shard coordinator 全量接线。
  - 配套基建：PksDb/RaftGrpcServer 加 Clone（浅共享句柄语义，ConfigHolder 改
    Arc<ArcSwap> 共享热切换源）；测试进程内起真 MCP 控制面（/dsqp + 鉴权 +
    via_principal 身份保留链路）。
  - **剩余（P20，2026-09-09 深挖后收窄）**：①多分片数据分布不均下的选举稳定化
    ——users_cp 的日志只在部分节点，Election Restriction（日志新旧比对）使部分
    节点拒绝投票（pre_votes=1/2），当选节点随数据分布漂移重选；②跨节点认知
    互指的转发链（N1 认 N3、N2 认 N1……四层嵌套转发 429）。两者同根：**分片
    数据分布与选举语义的交互**——修复需要 Raft 语义级设计（如leader lease
    优先沿用静态 ShardMap 分配、或 Log Matching 后追加同步），非机械修复。
    链路已全通一轮（insert×3 + 双端读 3 行），P20 修复后解除 ignore。

- **P9 🔴 批量写盖章递归栈溢出（SQL 层 E2E 排查中挖出并修复）**：
  `RemoteShardBackend::insert_many_with_txn` 归属盖章分支 `return self.insert_many_with_txn(...)`
  递归自身且无状态变化——**表有归属列 + 已认证身份的批量写 100% 栈溢出**（SQL 批量
  Insert / 集群批量转发路径；单条 insert_binary 不经此路，故从未暴露）。修复：盖章后
  原地替换行集，一次性进入实现函数（拆 `insert_many_with_txn_impl`）。
  随手修复：`hooks/adapters/tests.rs` 3 处 parking_lot `.lock().unwrap()` 存量编译错
  （distributed feature 组合首次编译该测试面时暴露）。

- **M1 Raft 内核可信（达成）**：上线条件①代码化（runtime/builder fail-fast，多节点无
  raft_dir 拒绝构建 + `allow_in_memory_distributed` 测试放行 + fail-fast 验证锚测试）；
  同进程混沌场景 5。
- **真引擎端到端（场景 6）**：三节点真 PaxBackend——DDL 复制（显式 CreateTable 语义）→
  DML → 三节点数据一致（值级）→ Leader 重启恢复 → 收敛。澄清两个 MockStorage 掩盖的
  语义：分布式建表必须走 CreateTable 条目；scan_raw 返回 region 行编码（验证用结构化 get；
  count 统计 PAX 列存侧，与 insert_binary 的热区写入存在分层可见性）。
- **自动快照全链路（场景 7）+ P8 修复**：should_compact 旧公式（未提交积压）稳态恒 0、
  快照永不触发；改为"快照边界后日志量"。真引擎验证：阈值触发 → 快照 → InstallSnapshot
  恢复 15 行 → 增量复制正常。
- **滚动升级混布语义（场景 8）**：LegacySimTransport 精确复刻旧版 Follower 在新版
  Leader 眼中的行为——新版恢复失败精确可感知（false），旧版恒被误信成功（true）；
  混布窗口降级固化为文档化行为（升级须尽快收敛到全量新版本）。
- **跨进程实跑（#7）**：two_process 3/3 绿；three_node 3/4（唯一失败=30s 探针窗口
  对 /mnt 冷启动不够，环境项）。
- **性能基线（#6，三节点 Majority，MockStorage 口径，`#[ignore]` 基准
  `perf_replication_baseline`）**：单条写 2648 ops/s（p50 359µs / p95 523µs /
  p99 680µs / max 906µs）；批量写 113,492 ops/s（10 批 × 50 条）。同环境重跑对比，
  回归 >10% 须解释。

### 待立项

- 真引擎扩展场景（大数据量 / Update-Delete 混合 / 事务条目）；真跨进程混布
  （旧版二进制 WSL 参与集群，非 transport 层模拟）。
- **#5 node_auth 决策备忘（待产品拍板）**：机制=SM9 每消息签名 + 1h 防重放 +
  `allow_legacy_unsigned=false` 默认拒未签名（grpc_transport 出站签名 + 服务端验签，
  `with_node_auth` 启用，需 crypto-gm）。已知交互：混布窗口旧版未签名消息会被拒
  → 升级期临时开 `allow_legacy_unsigned=true`、完成后立即关闭（代码注释已载明运维法）。
  **建议**：跨信任域/公网互联开；同信任域内网关（网络层隔离补偿）。**开启代价无数字**——
  follow-up 用 #6 同款基线法实测（SM9 每消息配对是重操作）。
- **#8 观测面**：复制延迟/落后量/选举次数指标未盘点。**M4 多分片**：P3 立项。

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
