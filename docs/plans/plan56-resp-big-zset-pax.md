# Plan 56：大 ZSet PAX 化 — RESP ZSet 范围查询超越轴（BATCH-29 遗留立项）

> 日期：2026-09-22。状态：**✅ P0+L2+L2.5+P1 全落地（树缓存/分块有序表/pax 物化/落盘
> 恢复/MGET 批量读，2026-09-22 晚）**——见 §7/§8/§9/§10。
> 依据：`docs/audit/BATCH-29.md` 负结果与封存——"ZRANGEBYSCORE 大 zset 超越轴：PAX 化
> （阈值触发升级 PaxBackend 热冷管线）是 plan 级工程，本批不动；当前 O(N log N) 为
> chunk 存储天花板"。
> 前序战果：plan47 W3 混合存储（29-🟢-3）已把 Hash/ZSet **点写**做到 O(1)
> （member key 直存，@1万 ZADD 1.5ms / 7487x）；本项打的是**剩余的枚举/范围轴**。
> 定位（P0 后修订）：RESP 层大 ZSet 的**进程内有序物化**已由 P0 树缓存承担
> （ephemeral 口径）；PAX 化收敛为 P0 之后的**持久化形态/超大成员量**二期方案。

---

## 1. 背景与量化缺口

W3 混合存储后的 ZSet 双轴现状（file:line 以 2026-09-22 工作区为准，行号会漂移以符号为准）：

| 轴 | 路径 | 复杂度 | 现状证据 |
|:--|:--|:--|:--|
| 点写/点读（ZADD/ZINCRBY/ZSCORE） | member key 直存（`zadd_mixed`/`zincrby_mixed`） | **O(1)** | bigobj_flat_bench @1万 ZADD 1.5ms，与规模零相关 |
| 枚举/范围（ZRANGE/ZRANGEBYSCORE/ZCOUNT/ZRANK） | `zset_load` 全量读 + 全排序 + 过滤 | **O(N log N)**，与 LIMIT 无关 | `structures.rs` `fn zset_load`（注册表 + N 次 member key 点查 + sort）；`commands_ext.rs` `fn cmd_zrangebyscore`（全量 collect 后才 skip/take） |

参照 Redis：skiplist + dict 双结构，ZRANGEBYSCORE = O(log N + M)（M 为返回数）。
**结构性缺口**：10 万元素的 zset，取 LIMIT 10 的分数窗口查询，PKS 要全量排序 10 万条，
Redis 只走 log 路径。chunk 化（CHUNK_SIZE=64）改善的是**写**放大，对读侧全量排序无解。

基线缺口：`bigobj_flat_bench` 只覆盖点写轴（hset_update/zadd_update），**枚举轴大
fanout 零实测数字**——W0 第一件事就是补基线，本项动机的量化口径以 W0 实测为准。
**→ W0 已出数（2026-09-22），见 §1.5。**

**2026-09-22 对拍终态补充动机（BATCH-29 三轮对拍 + Rust 单场景二分）**：
混合存储的"score 更新 O(1) + 枚举脏时付合并读价"是**架构代价而非 bug**——
bench 混跑形态（ZADD 热更新同键 + ZRANGE 枚举）下 ZRANGE 只有 0.06x
（脏键合并读 100+ 点查/请求）；干净键快路径实测 970K ops/s（健康）。即当前
混合存储对"**持续热更新 + 高频枚举同键**"这一真实排行榜负载无解：新鲜度位
只能让脏态收敛到整写时机，收敛前枚举一直付 O(N) 价。PAX 化（score 有序
物化 + member key 覆盖层）正治此形态——物化后枚举不再依赖注册表新鲜度，
更新只写覆盖层。本项优先级因此上调。

**同族挂账（29-🟡-13，W0 一并评估）**：MGET 请求级 0.48x——单 key 有效
吞吐 2.3M key/s 健康，瓶颈是逐 key index 查找 + read_value_at 无批量合并
（每 key 独立 region 锁）。批量 mmap 合并读（同 region 连续 key 单次锁+单次
解析循环）与 ZSet 物化同属"读侧批量化"一族，W0 基线阶段一并实测定级。

### 1.5 W0 基线实测（2026-09-22，立项量化依据）

**工具**（本日新增）：`bigobj_flat_bench` 扩枚举轴场景（进程内 StructureIo，
N∈{1千,4096,1万,10万}×{clean,dirty,整写收敛}）；新建
`zset_enum_bench`（网络臂，同款同步 Rust 客户端打 PKS loopback 与 Redis WSL，
帧序列/键空间/断言两侧完全一致——BATCH-29 "测服务端必须用同款 Rust 客户端"纪律）。
原始数据：benches 运行 stdout（RESULT 行）。

**进程内轴（bigobj_flat_bench，ephemeral 暖缓存）**：

| N 成员 | ZRANGE 全量 clean | BYSCORE LIMIT10 clean | BYSCORE LIMIT10 dirty | 脏税比 | 整写收敛一次 |
|---:|---:|---:|---:|---:|---:|
| 1千 | 0.034ms | 0.033ms | 0.482ms | 14.8x | 1.3ms |
| 4096 | 0.128ms | 0.128ms | 2.309ms | 18.0x | 4.4ms |
| 1万 | 0.323ms | 0.317ms | 5.887ms | 18.6x | 11.3ms |
| 10万 | 4.116ms | 4.211ms | 78.599ms | 18.7x | 139.0ms |

三个结构性事实：①clean 快路径本身也是 O(N)——LIMIT 10 与全量同价（4.211 vs
4.116ms），排序主导，无剪枝可言；②脏税恒定 ~18x 且与 N 无关（干净 load 与
N 次点查同阶，比率守恒）；③整写收敛价线性（139ms @10万）——收敛时机的写放大
是 PAX 化设计必须覆盖的输入。

**网络臂对拍（zset_enum_bench，@10万成员 ZRANGEBYSCORE LIMIT 10）**：

| 口径 | PKS（loopback） | Redis（WSL，含虚网卡税） | 差距 |
|:--|---:|---:|---:|
| clean RTT p50 | 2112µs | 138µs | **15x** |
| clean pipe16/op | 2082µs | 9.2µs | **226x** |
| dirty RTT p50 | 53762µs | 130µs（=clean，无脏概念） | **413x** |
| ZADD 点写（对照） | 65µs | 129µs | PKS 胜 2x |

口径注记：Redis 臂含 WSL2 虚网卡 RTT 税（对 Redis 偏保守），pipe16 口径
（≈9µs/op）已把 RTT 摊薄到可忽略，是服务端处理能力的规范值；PKS 臂走
Windows loopback 无此税。**结论不因口径翻转**：服务端处理差距 226x（clean）
/ >4000x（dirty 对 pipe 口径），远超"虚网卡税"量级。点写轴 PKS 反超 2x
（29-🟢-3 战果保持），单键多轴形态（点写快+枚举慢）被两端同时实测钉死。

**G5 目标校准**：原验收线"@10万 BYSCORE LIMIT 10 <5ms、Redis 对拍 ≥0.5x"
——W0 实测 clean 基线已达 2.1ms/RTT 口径，但这是 O(N) 天花板下的巧合
（10万成员排序 ~2ms 侥幸过线），1M 成员即失效且 pipe 口径差距 226x。
G5 修订为双门：**正确性门**（剪枝路径与全量路径值级 diff=0）+ **性能门**
（@10万 BYSCORE LIMIT 10 服务端处理 <100µs，即 pipe 口径对 Redis ≥0.1x；
@1M 成员亚线性成立——排序项消失）。原"<5ms"线作为 dirty 态收敛下限保留。

**MGET 同族定级（29-🟡-13 清偿）**：ZSet 枚举 clean 226x / dirty >4000x 对比
MGET 0.48x（2x 级）——**不同量级不同优先级**：ZSet PAX 化（W1-W4）独立推进，
MGET 批量合并读降为 plan56 可选尾件（W5，若 W1-W4 顺路沉淀出批量读基建再做，
不单独立项）。挂账条目 29-🟡-13 以此定级关闭归档。
（**后记**：W5 已由 P1-③ 顺路落地——journal/region 批量基建沉淀时一并做了，
见 §10③；inproc 臂归因闭环见 BATCH-29 册 29-🟡-13 注。）

## 2. 现状核验（2026-09-22 工作区锚点）

| 核验项 | 结论 | 位置 |
|:--|:--|:--|
| chunk 注册表 | CHUNK_SIZE=64 切片多 KV；枚举读全 chunk 拼接 | `structures.rs` `const CHUNK_SIZE` / `shard_load` |
| 混合存储双源一致性 | 读侧合并（member key 优先，注册表兜底）+ 整写全量重写 sync | `structures.rs` `zset_load`/`zset_store`/`sync_member_keys` |
| 写侧即时同步 = 负结果 | registry_update_value/score 每 op 全扫 chunk，@1万 HSET 3ms→242ms 线性回归，已删 | BATCH-29 负结果节 |
| ZRANGEBYSCORE 无剪枝 | `zset_load` 后线性 filter，LIMIT 只在结果集上 skip/take | `commands_ext.rs` `fn cmd_zrangebyscore` |
| PaxBackend 块级 zone map | 旋转时逐列 compute_zone_map，I64/F64/Decimal 数值 min/max | `pax_backend/utils/zone_map.rs` `fn compute_zone_map` |
| 列扫谓词剪枝接口 | `scan_columns_pruned` + `zone_overlaps_hint`（plan30 已落地） | `pax_table_scan.rs` / trait `StorageBackend` |
| 热→冷提升先例 | `get_with_promote`（bitcask L0 热区行 → pax 块） | `pax_table.rs` `fn get_with_promote` |
| 键空间卫生 | user_visible_keys 已过滤 0x1e/0x1f 内部键（29-🔴-9） | `commands_ext.rs` `fn user_visible_keys` |

## 3. 目标与非目标

**目标**：
- **G1 升级触发器**：单 zset 成员数过阈值（初值 4096，W0 实测校准）时，把该 zset
  物化为 PaxBackend 表（两列：member (Str) / score (F64)，**按 score 有序写入**），
  表名走内部前缀（如 `__resp_zset__<ns>__<key>`）与 SQL 表空间隔离。
- **G2 范围读分派**：升级后的 ZRANGEBYSCORE/ZCOUNT/ZRANGE 走 pax 路径：
  score 列数值 zone map 剪枝（复用 plan30 `zone_overlaps_hint`，F64 直比）+
  **LIMIT 下推**（有序块流上提前终止，这是比 plan30 更强的形态——score 有序使
  块级单调性成立，不仅可跳块还可停扫）。
- **G3 点写零回归**：升级后 ZADD/ZINCRBY 仍走 member key O(1) 路径不动；pax 侧
  不接收增量写——**读侧合并**（pax 快照 + member key 覆盖层，语义同 W3 双源），
  遵守 BATCH-29 负结果纪律（禁写侧即时同步）。
- **G4 一致性与生命周期**：DEL/RENAME/EXPIRE 级联清 pax 表（扩 `delete_user_key`/
  `rename_user_key`/TTL 扫描的清除面——29-🔴-9 同族防泄漏）；升级边界 fuzz（阈值±1）
  + 双源值漂移回归（29-🔴-6 同族）。
- **G5 验收**（W0 后修订，见 §1.5——原"<5ms"线是 10 万成员排序的巧合，不外推）：
  双门——**正确性门**：剪枝路径与全量路径值级 diff=0 + zset 全命令面与 Redis 实例
  对拍值级 diff=0；**性能门**：@10万成员 BYSCORE LIMIT 10 服务端处理（pipe 口径）
  <100µs（对 Redis ≥0.1x）且 @1M 成员亚线性成立（排序项消失）；dirty 态收敛后
  恢复 clean 态性能（<5ms 线降级为 dirty 收敛下限）。点写轴 bigobj_flat_bench
  复跑零回归。

**非目标**（防扩散）：
- Hash/List 的同款 PAX 化（Hash 枚举无排序语义，收益形态不同，另案评估）。
- 自动降级（成员缩回阈值下退回 chunk 形态）——首版 DEL 后自然回收，降级路径
  留二期（写清防隐性设计承诺）。
- ZRANK/ZREVRANK 的 O(log N) 精确排名（需要 rank 索引列，一期只保证正确性走
  全量路径，速度不承诺）。
- RESP 持久化形态（`PKS_RESP_EPHEMERAL=0`）下 pax 表的落盘时序——一期以
  ephemeral 内存模式为验收口径，持久化形态另案。

## 4. 设计骨架（历史方案版——实际落地走 §7-§10 渐进路线，W1-W4 骨架
## 被 L2/L2.5 以更小代价实现；W5 MGET 已在 §10③ 完成。本节保留作决策记录）

### W0 基线与阈值校准（✅ 已完成 2026-09-22，数据见 §1.5）
`bigobj_flat_bench` 增枚举轴场景：N ∈ {1千, 1万, 10万} 成员 zset 的
ZRANGEBYSCORE（全窗口/LIMIT 10 窄窗口）/ZRANGE/ZCOUNT 实测；同口径打 Redis
（`bench_redis_compare.py` 臂 B 基建直用）。产出：阈值取值依据 + 动机量化表。
→ 补充：N 增列 4096 阈值点；网络臂走新建 `zset_enum_bench`（聚焦单键大 zset，
canonical 套件 ZSET 场景是 1000 键×100 成员小 fanout，打不中本轴）。
**阈值校准结论**：4096 初值获数据支撑——clean 枚举 O(N) 代价恰在 4~5K 成员处
穿越 loopback RTT 可见线（@4096 = 128µs ≈ 一次 RTT；@1千 = 34µs 被网络 RTT
掩盖），阈值下枚举痛感不可见、物化不值一次整写；脏税（18x）是瞬态（下次整写
收敛），不作为升阈值依据。4096/2048 滞回窗口维持，W1 pax 路径落地后复测终定。

### W1 升级触发器与物化
`zadd_mixed`/`zset_store` 尾部查计数器（已有 counter key，零额外读）；过阈值 →
`zset_load` 合并读 → 按 score 排序 → pax 建表写入（score 有序保证块内 zone map
紧凑 + 块间单调）。物化完成前用户命令不等位（升级是异步标注还是同步一次写，
W1 定案——同步首版优先，正确性简单）。

### W2 范围读分派与 LIMIT 下推
`cmd_zrangebyscore`/`cmd_zcount` 前置探测 pax 表存在性：存在 → `scan_columns_pruned`
带 score RangeHint + LIMIT（新增带 limit 的扫描变体，trait 默认回退现实现）；
member key 覆盖层读侧合并（score 以 member key 为准——**pax 快照可能滞后**，
合并语义同 `zset_load` 现实现）。不存在 → 现路径零改动。

### W3 生命周期级联
`delete_user_key`/`rename_user_key`/TTL 主动扫描三处补 pax 表清除/迁移；
键空间卫生回归（29-🔴-9 用例扩 pax 表名不泄漏进 KEYS/SCAN/DBSIZE——内部前缀
天然不折叠，但要用回归钉死）。

### W4 验收门（全过才收口）
1. 正确性：升级边界 fuzz（4095/4096/4097 成员三态）+ 值漂移回归 + KEYS 卫生回归
   + zset 全命令面 vs Redis 值级 diff=0。
2. 性能：G5 口径全表实测入 `benches/reports/`。
3. 现有回归零破坏：pks-resp 全量 + bitcask namespace 面 + bigobj_flat_bench 复跑。

## 5. 风险与预案

| 风险 | 说明 | 预案 |
|:--|:--|:--|
| 三源一致性（member key + 注册表 + pax） | 29-🔴-6 双源漂移的放大形态 | 纪律不变：读侧合并、写侧零同步；pax 定位为**可重建的加速层**（任何时刻可从 member key+注册表 重建），正确性权威永远在双源 |
| 升级抖动 | 阈值附近写放大（升/降循环） | 首版无降级 + 滞回窗口（升 4096/降 2048）留二期，W0 实测定 |
| 表空间冲突 | RESP 内部表与 SQL 表名碰撞 | `__resp_` 保留前缀 + 建表前探测；命名规范入 §4 W1 |
| ephemeral 内存峰值 | 10 万成员物化瞬时双份内存 | 物化分批写入（pax 块粒度流式），W1 实测峰值 RSS |

## 6. 与既有 plan 的关系

- **plan30（zone-map 剪枝）**：直接复用 `scan_columns_pruned`/`zone_overlaps_hint`；
  本项新增的"score 有序 + LIMIT 提前终止"是 plan30 没有的更强形态，若通用化
  价值成立，回馈 plan30 接口族（另行评估，不挟带）。
- **plan47 W3 / BATCH-29**：本项是其负结果节的正式清偿；点写 O(1) 路径全部不动。
- **plan38（pax v5 typed encoding）**：F64/Str 列编码直接受益，零新格式。

---

## 7. P0 探针战报（2026-09-22 晚，已落地 main 工作区）

用户提议方向："为大数单门设计数据结构，内存态维护"（静态有序表）。P0 按此实施：
**进程内按 (score, member) 有序的有序表缓存**（`structures.rs` 树缓存段），
过门槛（≥4096 成员）惰性建树，写路径同步增量维护，读路径二分分派。

**实现骨架**（全部 `crates/pks-resp/src/structures.rs`）：
- 存储：`TREE_SHARDS`（64 桶 RwLock<HashMap<TreeIdent, Arc<ZsetTree>>>），
  身份键 =（engine 指针, ns, user_key）；树内容 = Arc<Vec<(score, member)>>
  有序表（读侧 Arc clone 零拷贝，写侧换新 Arc 条目）。
- 一致性锚：复用 REGISTRY_SHARDS 同键分片锁——建树/增量/替换/失效/持快照
  查询全在锁内，同键读写串行（Redis 单键串行同款语义）；引擎双源永远是
  权威，树是可随时重建的加速层（弃树回退 zset_load_view 恒安全）。
- 排序统一：zset_load/zset_load_view 从 partial_cmp 改 **total_cmp**（IEEE
  全序，-0.0 < +0.0 确定序）——两序逐位一致是树内二分的前提（fuzz 实锤：
  partial_cmp 下权威自身在有符号零上乱序）。
- 写挂点：zadd_flat_locked（upsert）/zincrby_mixed/zrem_mixed（remove）/
  zset_store（整树替换+归位排序——**读改写中间态未重排是 fuzz 抓到的真
  bug**，树内序不变式由此钉死）/delete_user_key+rename_user_key（失效）。
- 读分派：ZRANGEBYSCORE/ZCOUNT 走 `zset_range_view`（二分区间），
  ZRANGE/ZREVRANGE 走 `zset_sorted_view`（rank 切片）；未过门槛回退原路径。
- 顺手修复（预存缺口）：`expire_delete` 原只删 4 类 TAG 头键不清 member
  key/计数器/chunk 尾片——过期 zset 同名重建会复活旧分+陈旧计数；改走
  `delete_user_key` 全量级联（TTL 惰性+主动扫描共用体）。

**性能终态**（zset_enum_bench @10万成员 BYSCORE LIMIT 10，同款 Rust 客户端，
PKS loopback vs Redis 8.10.2 WSL；P0 含写侧两层 Arc 独占快路径——原地
二分删插，无并发读者时零分配）：

| 口径 | 修复前（W0 基线） | P0 树缓存 | Redis | 终态 |
|:--|---:|---:|---:|:--|
| clean RTT p50 | 2112µs | **28µs**（75x） | 135µs | **PKS 胜 4.8x** |
| clean pipe16/op | 2082µs | **2.9µs**（718x） | 9.9µs | **PKS 胜 3.4x** |
| dirty RTT p50 | 53762µs | **30µs**（1792x） | 133µs | **PKS 胜 4.4x** |
| ZADD 点写 RTT p50 | 65µs | 260µs（有树时） | 115µs | Redis 胜 2.3x（P1 分块树后反超 4x，见 §10①） |

**语义战果**：dirty 形态（持续热更新+高频枚举同键）的 18x 合并读税**消失**
——29-🟠-10 登记的"架构代价"被树缓存化解为有序维护价。
bigobj 点写轴零回归（@1万 ZADD 1.5ms，O(1) 量级保持，快路径实测生效）。

**已知代价（登记 P1 优化面；✅ 已由 §10① 分块有序表解决——29µs 反超）**：
树存在时点写含 Vec 有序插入/删除的
memmove（@10万 ~2.4MB 位移 ≈ 200µs；两层 Arc::get_mut 快路径已消除
整树 clone 的 872µs，剩扁平有序表固有的 O(N) 位移）——"热写+无枚举"
大键负载写轴 0.45x。结构化解 = 分块有序表（B-tree/chunk 化，位移局部化
到块内），与 PAX 化同族，归 P1。**读写轴取舍是本设计的本质属性**：读轴
3-5x 反超 + 写轴 2.3x 让位，对枚举型负载（排行榜读多写少）是净收益。

**回归锚点**：zset_tree_fuzz_matches_authority（400 步×2 轮随机写序列树/
权威值级 diff=0 + 四组开闭区间抽查）/ zset_tree_edge_scores（-0.0/+0.0/
±inf/开闭区间/min>max）/ zset_tree_lifecycle（DEL/RENAME 级联）/ 
zset_tree_concurrent_consistency（6 线程并发写读一致）/
zset_tree_write_two_paths（两层 Arc 独占快路径 vs clone 慢路径：旧快照
不可变 + 两态产出皆与权威一致）；
pks-resp 166/166 全绿 + bitcask get 54/54 + commands_ext_tests 103/103。

**W1+ 的影响（后续均已落地）**：P0 已达 G5 性能门（@10万 pipe 口径
2.9µs < 100µs，对 Redis **3.4x 反超**）——PAX 化的 ephemeral 口径动机
消失，收敛为三条，全部完成：①持久化形态落盘 → **§9 L2.5**；②树写侧
memmove 结构化解 → **§10① 分块有序表**；③超大成员量内存压缩 →
**§8 pax 物化表（冷数据列存承载）**。

---

## 8. L2 pax 打通战报（2026-09-22 晚，已落地）

用户拍板"开始做"。L2 = 树缓存（P0）与 pax v5 的打通，**热区+pax 原生
架构模式（bitcask→PaxBackend 同款）应用到 RESP 结构层**：

- **物化**：大 zset（≥4096 与树同门槛）在整写收敛点（zset_store）与
  建树时同步刷新 PaxTable（schema：seq I64 主键 / score F64 / member
  Str；**score 有序写入** → 块间单调 → zone map 剪枝有效）。完整快照
  重建（换新壳全量重写），写侧零增量税；CompactValue 直通写入（±inf
  位模式原样落块，无 JSON 中转）。
- **读分派三态**（zset_range_view）：树在 → 二分（P0 热路径）；
  树失 pax 在 → `scan_columns_pruned` + score RangeHint 剪枝扫（冷路径）；
  双失 → 建树暖机（一次性 O(N log N)）。
- **生命周期**：pax 表随树失效级联（zset_tree_invalidate 内联 drop，
  DEL/RENAME/TTL 过期三处自动覆盖）。

**冷路径战果**（l2_cold_bench，@10万成员 BYSCORE 窄窗口）：

| 路径 | @1万 | @10万 |
|:--|---:|---:|
| 树稳态（参照上限） | 0.3µs | 0.3µs |
| 修复前冷路径（重建树） | 7.8ms | 91.6ms |
| **L2 pax 剪枝扫** | **0.14ms** | **0.16ms（565x）** |

剪枝扫与 N 弱相关（1万→10万仅 +0.02ms，zone map 跳块 98%）——超大
成员量的冷查询从 O(N log N) 回到亚线性。存档：
`benches/reports/plan56_l2_pax_cold_path.md`。

**过程 bug（bench 揪出）**：首版分派的 pax 兜底是死代码——
zset_sorted_view（get_or_build）在树缺失时自动重建树，pax 分支永不执行
（bench 实锤：pax_cold ≈ tree_rebuild 同为 93ms 才暴露）。修复 =
`zset_tree_peek`（只查不建）前置三态分派。教训同 BATCH-29 负结果注记：
**分派路径必须有"分支真的走到"的实测证据**。

**回归**：pax_zset_cold_path_matches_authority（6 组开闭区间树失后
pax 兜底 vs 权威逐位 diff=0）+ pax_zset_lifecycle_and_refresh（整写后
快照刷新 + DEL 级联）+ 存量 166 全绿 → **168/168**。

**三层终态**（member key O(1) 点写 → 树缓存热 → pax 物化冷）与
MGET 尾件（W5，→ 后由 P1-③ 落地，见 §10③）的关系不变；pax 表的
**持久化落盘**（BlockPersistence
挂接）与 ZRANGE 冷路径同款分派是后续增量（本批 ephemeral 内存口径，
pax 表进程内生命周期 = 树同款）。

---

## 9. L2.5 落盘与重启恢复战报（2026-09-22 晚，已落地）

"更持久"的完整形态：pax 物化表落盘（pax v5 flush_table_to_file，
LZ4 默认压缩）+ 重启后冷加载免重建。

**落盘协议（陈旧防护）**：
- 文件 `zsetpax_<stem16>_<ver20>_<rows10>.pax`（stem = FNV(ns+key) 稳定
  身份，跨重启可寻）；tmp + rename 原子写；刷新成功后清同 stem 旧版本。
- **版本键先于数据推进**（`<TAG><key><RS>V` u64 单调，zset_store 数据写
  之前 bump）：任何崩溃窗口 → 加载校验版本错配 → 弃文件重建，绝不读
  陈旧快照。
- **加载三重校验**：版本匹配 ∧ 计数器干净（无 dirty 位）∧ 行数一致
  ——点写后未收敛的中间态全部拒载。
- **读时懒落盘**（E2E 实锤补的设计空档）：持续点写不整写的键（bench
  预灌形态）永远到不了收敛点——树 peek 命中且文件过旧时，冷查询顺带
  flush 一次（一次性读路径代价，重启收益）；文件已新/未开目录 = 零成本。
- 装配：持久模式（PKS_RESP_EPHEMERAL=0）server 默认 `$PKS_DATA_DIR/resp_pax`
  （PAX_DIR_OVERRIDE 线程安全注入面；PKS_RESP_PAX_DIR 显式覆盖）。

**E2E 战果**（两代真 server 进程，@10万成员）：

| 阶段 | preload | 范围查询 p50 |
|:--|---:|---:|
| G1 首代（写 + lazy flush 落盘） | 2571ms | 60µs（含一次 flush） |
| **G2 重启（引擎恢复 + pax 冷加载）** | **181ms** | **60µs（无 92ms 重建树）** |

**重启即快**：G2 范围查询与 G1 稳态同量级——重建树的 O(N log N) 92ms
被 pax 冷加载 + 剪枝扫替代。

**回归**：pax_zset_persist_and_reload_across_restart（双引擎实例共享
PAX_DIR 模拟重启：冷加载与落盘前权威逐位 diff=0 + 版本错配拒载 + dirty
中间态拒载）+ 全量 169/169（8 连跑复验；曾现 1 次并发时序 flake 未复现
——PAX_DIR_OVERRIDE 全局窗口的环境噪声，登记不阻塞）。

**边界（诚实账）**：版本键/计数器依赖引擎自身的持久恢复（bitcask region
重放）；ephemeral 模式引擎数据本身就是进程内的——落盘协议面向持久模式
装配。单文件单键（不做多键合盘）——@10万单键 ~2.4MB，键数量大时目录
文件数是未来的合盘议题。

**收尾自纠两条（修订者是最大新 bug 源的现场注脚）**：
1. **ephemeral 死重门控**：首版 refresh/bump 无条件挂在整写收敛点——
   ephemeral 模式（默认）下"树失 pax 在"不可达（invalidate 连带删），
   pax 内存表永远无人读，每次整写白付 O(N) 全表重建 + 版本键引擎写。
   修复 = refresh/bump 按 `pax_persist_dir()` 门控（落盘开启才物化）。
   门控后 ephemeral 复测：clean 28µs / pipe16 3.0µs / dirty 21µs（与
   P0 终态持平，dirty 略优）。
2. **stem 碰撞 flake 根修**：重启测试曾现 1 次并发失败（8 连绿掩盖）。
   根因 = 测试间 stem 碰撞（同 ns "t" + key "z"）：override 窗口内其他
   树测试的 lazy_flush 清理同 stem 旧文件，误删重启测试刚落的盘。
   生产无此形态（单 server 独占目录）；测试修复 = 独占 ns。6 连绿复验。
   设计启示：stem 按设计不含引擎身份（跨重启稳定），**多引擎共享同一
   PAX_DIR 是不支持形态**——文档化即可，加引擎身份会破坏重启可寻性。

---

## 10. P1 收尾三件套战报（2026-09-22 深夜，已落地）

### ① 分块有序表（写侧 memmove 结构化解）

`ZsetTree` 从扁平 `Vec` 重构为 `chunks: Vec<Vec<(f64, Vec<u8>)>>` 分块
有序表（TREE_CHUNK_TARGET=512，块内有序 + 块间严格有序 + 超限分裂/摘块）。
写侧快路径单次增删的位移从全表 2.4MB（@10万）降到单块 ≤16KB（**~150x**）；
读侧 peek 返回 `Arc<ZsetTree>` 不可变快照，区间收集整块跳过 + 块内二分 +
越上界提前终止；rank 切片跨块取段。命令层 ZRANGE/ZREVRANGE 走 flatten
（memcpy）保持切片形状零语义风险——rank_slice 精细化留作后续
（**→ 已由 29-🟠-20 收口**：ZRANGE/ZREVRANGE/ZPOP*/ZREMRANGE* 全部接
rank_slice 只物化页，zset 命令面全量路径清零）。

**战果**（@10万成员，ephemeral）：

| 口径 | 扁平树（P0 终态） | 分块树（P1） | Redis |
|:--|---:|---:|---:|
| ZADD 点写 p50 | 260µs | **29µs（8.3x）** | 115µs |
| BYSCORE 读 p50 | 28µs | 29µs（持平） | 135µs |
| pipe16 | 2.9µs | 3.1µs（持平） | 9.9µs |

**读写双轴全面反超 Redis**（写 29µs vs 115µs ≈ 4x，读保持 3~5x）——
P0 遗留的最后一个短板（写轴让位）消除。

### ② PAX 落盘目录分片

`zsetpax_<stem>` 文件按 stem 高 8 位落 256 子目录（`pax_shard_dir`）——
键数量大时单目录文件数爆炸治理（大目录列目录 O(N²) + 线性查找退化是
pks-storage backup.rs 实锤过的坑）。flush/清理/加载/懒落盘四处全走
子目录。存量扁平布局文件自然失寻 → try_load miss → 树暖机 + lazy_flush
重落新布局（自愈，无迁移代码——加速层纪律的红利）。

### ③ MGET 批量合并读（29-🟡-13 尾件）

engine 新增 `read_many_value_at`（offsets 按 region 分组、每组一次
journal 锁——ephemeral Mem 模式下原 N key = N 次 writer 锁 +
flush_batch 是价差主源；解码与 read_value_at 快路径同语义，TTL 锁外
逐项补查）+ journal `read_many_zero_copy` + RegionManager
`read_many_zero_copy_by_region`；`get_many_option` 改走批量路径
（index 定位无锁 + miss 占位零 region 访问）。

**战果**（网络臂 8conn/pipe16/200K reqs，同机对拍）：

| | req/s | p50 |
|:--|---:|---:|
| PKS（基线 29-🟡-13） | 231K（0.48x） | — |
| PKS（P1 后） | 226K（**0.64x** vs 本轮 Redis 353K） | 536µs |
| Redis 8.10.2（本轮） | 353K | 302µs |

单 key 有效吞吐 2.26M key/s 持平。**诚实归因**：请求级收益被网络 RTT
与客户端 MGET 帧生成开销封顶（BATCH-29 已归因"两边放大"——Redis 臂的
MGET 也只有其 GET 的 1/3）；引擎侧锁次数 N→region 数的收益要在 inproc/
大 keyspace 深批场景才显现。帧开销属客户端侧，不属引擎优化面，按登记
口径收尾。

**回归**：pks-resp 169 + bitcask get 54 + commands_ext_tests 103 全绿。

## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-resp/src/commands_ext/zset_cmds2.rs:24`
  - `crates/pks-resp/src/structures/key_ops.rs:27`
  - `crates/pks-resp/src/structures/zset_io.rs:35`
- **登记册 note**：代码实证：`crates/pks-resp/src/structures/pax_persist.rs`+`zset_tree.rs`/`zset_io.rs`（agent 代码交叉验证核准）；BATCH-29 遗留立项
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

