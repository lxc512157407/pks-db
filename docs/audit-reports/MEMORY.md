# 存储审计记忆 — 批次 15（2026-08-10）

## 模块概况

- **kg_reasoner**：基于 GraphStore（CSR）的三元组存储 + 规则推理引擎，支持前向/后向推理。
- **learned_index_pla**：6 种学习型索引（PLA/LIPP/HIRE/WALDEN/SelfDesigning/Riemann）共存，无统一 trait。
- **graph_stream**：流式图边插入 + MinHash/Sketch 权重摘要，与 KnowledgeGraph 共享 GraphStore 底座。

## 关键决策与约束

1. **`train()` 输入验证已强化**：长度断言 + 有限值检查，拒绝 NaN/Inf 输入（`pla.rs:112-122`）。
2. **推理迭代上限已常量提取**：`DEFAULT_FORWARD_REASON_MAX_ITERATIONS = 10`（`reasoning.rs:19`）。
3. **规则推理 DoS 防护已量化**：`MAX_RULE_BINDINGS = 10_000` 截断嵌套循环 join（`reasoning.rs:32`）。
4. **`query_count: AtomicU64` 仅用于统计**：KnowledgeGraph 整体非线程安全，需外部 `RwLock` 保护（`graph.rs:31-35`）。
5. **`lookup()` 副作用模式**：4 种 learned index 通过 `&mut self` 更新统计字段，API 文档已显式标注。

## 待后续批次跟进

- 6 种 learned index 统一 trait 的 cost/benefit 重新评估（当前建议外部 adapter）。
- `remove_triple` 若需真正删除语义，需 GraphStore 补删边能力 + WAL 支持。

## 相关文件

- 详细记忆：`storage-audit-batch15-20260810.md`
- 审计 SOP：`docs/AUDIT-SOP.md`
- 架构文档：`docs/architecture.md`

---

# 记忆 — 批次 16（2026-09-06 审查报告修复战役，plan47-B5）

## 修复面

`docs/code_review_report_20260906.md` 出具当日闭环：5 个分布式 🔴 接线断裂全修
（选举心跳重置 / Leader 路由 / 幂等 (index,term) / 重试切片 / membership apply）、
WAL LSN 乱序根治（group_commit.rs send_gate 串行化，吞吐复测 78k vs 72k ops/s 无回归）、
上线建议 🟠 5 项 + 遗留 9 项全修。台账见报告 §9。

## 关键决策与约束（后续批次必读）

1. **`InstallSnapshotResponse.install_ok`（transport + prost tag=3）**：restore 失败
   不再回成功；proto 反方向（Proto→内部）固定 true 兼容新旧混布——旧版语义即
   "回响应=成功"，缺失字段按成功补齐防无限重推。PassthroughTransport（单节点）
   恒 true 是正确语义非谎言。
2. **2PC `evict_stale(10min)`**：只清内存簿记，不做隐式 rollback（与显式
   rollback 竞态）；中止语义由 CommitLog.find_in_doubt + recover() always-abort
   兜底。接线点 = commit/rollback 终态路径（非后台线程）。
3. **net_guard IPv6**：zone-id 剥 % 再 parse；两道（parse 金标准+文本层）都
   判不出的形态走 DNS 逐 IP 复检、失败=拒绝。产品策略：含 % 的 host 一律
   fail-closed（is_unsafe_host，RFC 3986 依据）——**公网 zone-id 也拒**。
4. **journal swap_file**：新 mmap 建立即 publish（对旧状态严格更新），尾段
   （UpdateFile/remove tmp_swap）失败降级 warn——防"mmap 指向已 rename 删除的
   旧文件永不自愈"。failpoint journal_swap_post 7 测试守护该语义。
5. **WAL 单条记录 256MB 上限**（group_commit_io 写侧）。读侧 record_len 对账
   文件长度的检查**原已存在**——曾有人叠"伪修复注释"冒充新增防御，已回退澄清。

## 教训（方法论，适用所有后续批次）

- **修完必 grep 调用方**："方法写了没接线"（evict_stale 零调用方）与"注释冒充
  修复"（reader.rs 零行为变更）都是单测扫不到的假动作；git diff 逐行核对
  行为变更才作数。A5 类死代码错误本轮重犯过一次。
- **注释里的行为描述会撒谎**：net_guard 首轮注释声称"parse 失败由 DNS 兜底"，
  实际 IPv6 分支自带 return 走不到 DNS——fe80::1%eth0 静默放行。读自己的
  注释也要当审查对象。
- **测试断言错才改测试**：zone-id"公网应放行"断言失败后先追产品语义
  （is_unsafe_host % 全拒有 RFC 依据），确认测试错才改断言固化语义。

## 待后续批次跟进

- 502 处生产 unwrap/expect 存量（本轮已修锁中毒/热路径子集，全量清扫长期工程）。
- 278 处 unsafe（SIMD/Vulkan FFI 集中）未动。
- 分布式"暂不上线"结论需以修复后多节点 E2E/混沌重新评估（本轮仅单测级）。

## 追加（2026-09-06 深夜）：报告状态全面收拢（用户点破后补齐）

- §1 整体评价/评级表、§2 指标、§3 状态行、§6 双口径表、§7 上线判断全部
  与 §9 台账同步——此前只加了正文修订块，**表和结论漏同步**（文档一致性教训）。
- **unwrap 普查口径缺陷**：原报告剥离脚本漏计 `#[cfg(test)] mod xxx;` 外部
  声明的单文件测试（`*_tests.rs`），生产 unwrap 真实存量 **2,053**（原 502，
  低估 4 倍）；pks-hooks delta=0 验证口径自洽。清扫立项按 §6 复测表 crate
  分布排优先级（bitcask 1,048 / crypto 292 / vector 173 / executor 150 …）。
- 分布式上线判断："绝对禁止" → **"待多节点 E2E/混沌重评"** → **"可用（带条件）"**
  （深夜三节点 E2E 全绿后终态，见报告 §9.5）。

## 追加（2026-09-06 深夜）：三节点集群 E2E 与两个引擎缺口

- **基建**：`tests/three_node_cluster_tests.rs`（GrpcTransport 真网络 + FaultyTransport
  分区 + RaftLogStore/RaftStateStore 持久化）；场景 1/2 必须持久化模式（内存模式
  追赶是已知降级边界——单测有先例注释，勿用内存模式跑分区追赶断言）。
- **缺口 1 FollowerCatchUp2**：send_heartbeat 现按 per-peer next_index 从
  RaftLogStore 携带追赶条目（[next_index, next_log_index)）；测试环境无后台心跳
  线程，分区/重启场景需手动 `send_heartbeat()` 驱动追赶（生产由 background.rs 驱动）。
- **缺口 2 MembershipWire**：RaftLogEntryProto 曾在序列化时丢 membership 字段
  （注释谎称"走专用 RPC"，全仓不存在）→ E5 Follower 接线真网络空转。现已加
  MembershipChangeProto（tag=4）双向转换；未知枚举值解码丢弃（畸形输入防御）。
- **配套观测面**：`ReplicationCoordinator::cluster_config()`（E5 断言成员认知用，
  此前 config 字段无公开访问器）。
- **教训**：真网络 E2E 是 proto 序列化/后台线程驱动类 bug 的唯一暴露面——内存
  直调单测永远扫不到（membership 丢失在单测下不可见）。partition_injection_tests
  的 partition_heal 场景在 E4b/E4c 修复后需显式心跳驱动（旧测试靠空洞 bug 通过）。
