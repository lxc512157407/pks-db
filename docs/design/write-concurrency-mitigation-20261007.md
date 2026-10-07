# 写并发缓解评估：读写两把大锁的收敛路线（plan61 P0.4）

> 日期：2026-10-07。状态：**2026-10-08 用户裁决修订：方案 B 撤销（重复造轮子），读写不互斥已由冷热区分离架构承担**。
> 数据依据：`benches/reports/table_write_lock_gate_20261007.md`（写锁门）+ `benches/reports/wire_compare_20261007.md` F9 行（读锁）。
> 本文档不写代码；改造面涉及 pks-storage / pks-bitcask lib 源码，动工前须过双查纪律。

## 〇、2026-10-08 用户裁决（最高优先级，覆盖下方方案 B）

**读写不互斥不需要新做——冷热区分离就是它的实现，勿重复造轮子：**

- `sort_cold_flush_by_pk` 默认 ON（2026-10-07 起，commit 9e53d13d）后，**单行走廊只 upsert bitcask 热区、不直写 pax**（`insert_with_txn__shell` 的 route_bitcask 分支）——INSERT 根本不取 `Arc<Mutex<PaxTable>>`。
- 读路径 bitcask 优先（热命中零 pax 锁）；pax 冷读持锁时长 = 列拷贝，µs 级（`pax_persist.rs:2-4` 注释口径）。
- 冷热转换（rotate_hot_to_cold）是批量收敛点——写积累在热区、由 rotate 一次性下刷，读写天然错峰。
- **测量门①的 47.4% 是直写 `PaxTable::insert_row` 的人造最悲观口径**（每行一锁上界），不是产品路径的真实竞争面。

⇒ 原「方案 B：ZSet 快照 MVCC 搬运到 PaxTable」**撤销**：语义与既有架构重复（读写不互斥），徒增块 Arc 化改造面与风险。写写串行保持 2PL（正确性来源，不动）。F9 案③（读读串行）维持阻塞（同事 journal WIP 脏面：journal/core/*.rs）。

**P0.4 剩余真活 = 读写混合真实路径验证 bench**（走 bitcask insert + pax scan 真实产品路径，验证架构声明的读写在混合负载下不互相拖垮；原验收口径第 1 条改按真实路径执行）。

## 一、问题坐实（两把锁各自串行化一条路径）

| 路径 | 锁 | 实测 | 来源 |
|---|---|---|---|
| 写写（同表写串行） | `Arc<Mutex<PaxTable>>` | 8线程 0.97M < 单线程 1.53M（净亏 37%），持锁Σ/墙钟 47.4% | 测量门①（2026-10-07） |
| 读读（ephemeral GET） | journal writer 互斥锁（含 `is_ephemeral()` 双重锁） | 串行 2.0M vs 8线程 0.41M（5x 退化） | F9 微基准（7c13ae63） |

## 二、候选方案盘点（各路径三案）

### 读路径（F9 三案，已有推荐）
- ①try_lock 快路径：省排队不除互斥——治标。
- ②flush 后快照轨 ArcSwap：发布 O(n) clone，写多不可接受。
- ③**append-only 共享缓冲**：快照=Arc+原子长度，发布 O(1)，读零锁零拷贝。**推荐**，前置=同事 journal 批落地。

### 写路径（本文档新增评估，对标 ZSet 先例）
- A **表锁粒度细化**（按 key 区间/分片拆锁）：改 `tables: DashMap<String, Arc<Mutex<PaxTable>>>` 内部结构，触面广（所有持锁点），且 PaxTable 写方法是 `&mut self`——拆锁=拆数据结构，风险高。
- B **ZSet 式快照 MVCC 搬运**（`zset_tree.rs:1-20` 先例）：读侧持不可变快照（Arc），写侧无读者在途→原地改，有读者→深拷贝换新条目。**语义与 plan53 OCC 方向一致**（读写不互斥、写写仍串行）。
  - 适配点：`PaxTable` 需要可 Clone 的不可变视图（块本体的 `Arc` 化——plan32 PAX-zerocopy-Arrow 共享已有先例可循）；
  - 收益边界：只解**读写互斥**，写写仍是串行（但写写串行本身是 2PL 正确性来源，不该拆）；
  - 成本估计：中等（改 PaxTable 内部块的共享方式，接口不变）。
- C **攒批摊薄锁开销**（批内 N 行一次锁）：executor 层改动，不动存储。最小侵入，但只缓解"每行一锁"口径的竞争，不解决读写互斥。

## 三、结论与推荐路线

1. **读写互斥用方案 B**（ZSet 快照 MVCC → PaxTable）：与 plan53 super-MVCC 三正解之「OCC 乐观验证」同向，做了就是 plan53 的第一块踏脚石，一石二鸟。
2. **读读串行用 F9 案③**（append-only 缓冲）：方案已定，等同事 journal WIP 落地即动工。
3. **写写串行保持**：这是正确性设计（到 COMMIT 的 2PL），不动。攒批（C）作为 executor 层的独立小优化另排。
4. 排序键稳定性：快照搬运须保 `sort_cold_flush_by_pk`（默认 ON）与快照读的兼容——rotate 重建块时若有读者持旧快照，走深拷贝分支（ZSet 同款语义），正确性无损。

## 四、验收口径

- 复跑 `table_write_lock_serialization_bench`：8 线程含读负载混合场景吞吐不再低于单线程（读写混合新 bench 待补——现有 bench 纯写，须新增 6读2写/读写对半两组）；
- 复跑 F9 `prof_ephemeral_get --release`：8 线程命中分支 ≥ 串行 1.5x（消 5x 退化）；
- 语义回归：`cold_flush_sort_tests` 6 测 + `dual_channel_alternating_writes_no_overwrite` + pax_parallel_tests 全绿。
