# Plan 33：旋转窗口聚类 — 让 zone map 在无序负载下真正剪起来

> 状态：**立项（2026-08-23，同日上帝视角修订 v2）**。前置：plan30（zone map
> 剪枝管道）+ plan32（零拷贝列共享 + keys-only）均已收口
> （`docs/plans/plan32-pax-zerocopy-arrow-sharing.md` §11）。
> 类型：存储核心改造（旋转路径），低写放大（排序零额外重写）。

## 1. 背景与动机

plan30/32 建成"剪枝跳块 × 该扫块零拷贝"的乘法管道后，TPC-H SF=0.5 实测
中位 16.4ms（对 DataFusion 裸地板 4.5ms = 3.6 倍）。但剪枝在 TPC-H 负载上
**几乎从未生效**：数据到达序无序，每个块的 zone map 区间几乎全域重叠，
"交空跳块"判定永不成立——plan30 的剪枝管道处于空转状态。

gap_analysis 归因（2026-08-23）：扫描侧单价已到头（gather 探针 3.0ms），
剩余差距三块：Q10/Q19 的 join/聚合执行（执行器战场，非本 plan）、Arrow
包装尾税（小头，但随剪枝乘法下降，见 §6）、**无序数据下剪枝失效（本 plan
主战场，砍总量）**。

## 2. 机制：旋转窗口聚类（本库架构独有窗口）

每次 bitcask→pax 旋转本来就要重写块（`rotate_hot_to_cold_inner` →
`register_binary_blocks`，`backend_helpers.rs:355+`）：解码行 → 按
`adaptive_block_size`（1024/4096/8192/16384，`pax_table_write.rs:30`）
`par_chunks` 切块 → 并行构建 PaxBlock（构建时算 zone map）→ 串行
register。**在 par_chunks 之前按聚类键排序，近零额外成本**（排序 vs 整个
解码+构建流水线是小头），换来块内值域收缩 K 倍（K = 窗口内块数）。

Databricks Liquid Clustering 要付整文件重写税才能拿到的聚类，我们在
必经的旋转路径上免费送。2026-06 顶论 clustering-gated 结论的直接对策。

**局部排序的数学（诚实版）**：单个旋转窗口是到达序的随机样本，窗口内排
成 K 块后每块 zone ≈ 该窗口值域的 1/K；选择度 s 的范围谓词在本窗口内触碰
≈ s + 2/K。**但多个窗口（多次旋转）累积后窗口间重叠——每个窗口都是全域
值域的一个缩影**。TPC-H 分批 load 口径（30 万行 / 批 600 触发多次旋转）
下，仅 W1 增量旋转的收益要按"窗口数开根"折减；**完整收益必须 W1（新数据
有序旋转）+ W2（存量列级重排）一起交付**——这是 v2 修订的核心结论，
W2 不是可选项而是验收前提。

## 3. 现状核验（2026-08-23 HEAD 锚定；行号会漂移，以符号为准）

| 事实 | 锚点 | 对 plan33 的含义 |
|:---|:---|:---|
| 旋转入口 | `rotate_hot_to_cold_inner`（backend_helpers.rs:377） | 排序插入点在其调用 `register_binary_blocks` 内 |
| **锁窗口结构** | register_binary_blocks：lock 取 field_names/types → **drop** → par 构建 → 再 lock 注册 | 排序必须放 schema lock 之后的无锁窗口（键列号已知 + 不拉长表锁） |
| V2/V3 双格式 | `split_raw_rows_by_fmt` 分流 | 提键走 codec `skip_value` 链（decoding.rs:179）跳到目标列；V3 定长布局按 schema 算偏移 |
| 块构建即算 zone map | `build_block_from_raw_v3`/fuse 构建（pax_table_write.rs:280+） | 排序后 zone map 自动收缩，写侧零改动 |
| key_index 重登记 | `register_block` 逐 key insert（pax_table_write.rs:1832） | 排序改变 offset，register 按新块重登记自动正确；key_index 是 HashMap 精确 (block,offset)，与行序无关 |
| **热点学习器是表级** | `HeatPredictor` per-table EWMA（hot_region.rs:163+） | **无列级访问统计**——plan32 §8"学习率已有数据"不成立；键推荐降级为 P2 薄观测（W4） |
| 剪枝消费侧 | `zone_overlaps_hint`（zone_map.rs）× `scan_columns_pruned`/`scan_keys_pruned` | 零改动，排序后自动受益 |
| 块列 gather 基建 | `gather_typed_column`（pax_table_scan.rs，plan32 后有共享/回退双路） | W2 列级重排直接复用（零行解码） |
| **chunk 数 = 触碰块数** | `scan_columns_impl` 跳过的块不产 chunk | 剪枝量化验收零新仪表：聚类前后 chunk 数差即触碰块数差 |

## 4. 设计

### 0. 与同事 create 拆分的边界（v1.1 修订，改动最小原则）

同事正在 create_table 链路活跃（d9fd2839 relations 透传先例 + 脏区
entity_persist/table_lock 等）。**v1 完全不碰 create 声明链**——聚类键的
声明、存储、读取全收进存储层自有域：

| 载体 | v1 落点 | 冲突面 |
|:---|:---|:---|
| 运行时键 | `PaxTable.cluster_by: Option<String>`（pax_table.rs） | 零（plan30/32 我方域） |
| 持久化 | `.pax` 格式 v2→v3：header reserved[0] 置标志 + 文件尾 TLV 段存键名（pax_io.rs/pax_io_table.rs，旧 v2 文件读回 None，兼容） | 零（存储自有格式，备份/恢复自动跟随 .pax） |
| 设置入口 | **唯一通道 = W2 `recluster_table(table, cluster_by)`**（存储层方法） | 零（v1 验收走存储层直调 + 测试；DSQP/admin 挂面等 create 边界清了再补一行） |
| ~~EntityDef 字段~~ | **v2 增量**（等 create 拆分合入后）：`#[serde(default)] cluster_by` + create 透传，约 5 行 | 届时战场已清 |

声明面（建表即聚类）从 v1 移到 v2：功能不减——recluster 本来就是必做
（存量重排 + 改键通道），v1 把"首次设键"也归入它；TPC-H 验收口径
load→recluster→query 不变。

### W1 聚类键运行时承载与旋转排序（核心）

- **键约束（v1）**：数值/日期族（I64/F64/Date/Timestamp/Decimal128——
  定长、skip 链提键成本可控）；Str 字典序聚类键与 plan30 Str zone map
  技术同源，但变长提键成本高，留 v2。键列不存在于表 / 类型不支持 →
  recluster 拒绝（ValidationError），PaxTable.cluster_by 不变。
- 旋转排序（`register_binary_blocks` 内，schema lock 之后的无锁窗口）：
  1. **索引化提键**：对 V3 行按 schema 偏移、V2 行走 `skip_value` 链
     （binary_codec/decoding.rs:179）提取聚类键值到
     `Vec<(SortKey, row_idx)>`（SortKey = 定长 8/16B 或 (i128,scale)）
     ——**排序索引而非移动 payload**（二进制行数据几 KB，直接 sort_by
     移动它 = 反复搬大块内存的性能陷阱）；
  2. `sort_by` 排索引（键缺失/null 的行稳定排尾部——null 全聚一块对
     `IS NULL` 查询也是聚类收益）；null 归一：任何非数值形态视同 null；
  3. 按排好序的索引重排 `v3_rows`/`v2_rows` 引用（`Vec` 一次 permute），
     后续 `par_chunks`/构建/注册**全链路零改动**。
- V2/V3 混合窗口（迁移期边缘场景）：各自排序，块间重叠接受（有效 K 减半，
  不过度设计——统一排序需跨格式提键两次，成本 > 收益）。
- fallback 行（自描述格式，走 `register_fallback_rows`）不排序。

### W2 存量重聚 recluster（列级重排，验收前提；兼唯一设键通道）

- **列级重排，不走行解码**：逐块从 `block.columns` 直接读聚类键列
  （`TypedColumn` 已 Arc 化，零解码）→ 全表合并生成排序索引（含 bitcask
  buffer 尾行——行格式，键直接取）→ 每列按索引 `gather_typed_column` 重排
  → fuse 构建器（`build_*` 家族）重建块 → 替换 `blocks` + 全量重建
  `key_index`。全程无行物化，SF=0.5（30 万行）量级毫秒~百毫秒。
- **参数化改键**：`recluster_table(table, cluster_by: Option<String>)`——
  v1 唯一设键通道（§0）。`Some(key)` = 设键并重排；`None` = 仅按现有键
  重排（多窗口合并场景）；改键 = 换键重排一次完成。admin/DSQP 面暴露，
  人工触发；自动触发（阈值/后台任务）明确不做——重聚是 O(全表) 操作，
  自动化收益/风险比不划算。
- 一致性：重排期间表写锁独占（与 save 同级）；bitcask 热区不动（重排后
  旋转合并自然收敛）；事务正在进行时拒绝（409 语义）。

### W3 验收（W4 见 P2）

### W4（P2 可选）列访问薄观测

- `build_range_hints` 命中时 per-table per-column 内存计数（一条
  DSQP/admin 查询可读，不持久化）。**只做观测推荐，不做自动改键**——
  聚类键是 DDL 时点决策，运行时统计的事后推荐 → 人工决策 → W2 recluster
  改键，闭环里 W4 只是"给人看数"，薄到 0.5 天，且**验收不依赖它**。

## 5. 非目标（防扩散）

- 全局排序/全局 zone map 合并（窗口间重叠是接受的现实，不建全局索引）。
- 多列复合聚类键（单列先证明收益；复合键是后续候选）。
- 自动改键/自动重聚调度（recluster 人工触发是唯一通道）。
- Str 聚类键（v2；变长提键成本另议）。
- 执行器 join/聚合优化（Q10/Q19 主账，另一战场，见 gap_analysis）。

## 6. 预期收益（含联动，实测前均为推演）

- 主账：范围谓词扫描量降到 ≈ s + 2/K；TPC-H 口径 W1+W2 后 lineitem 按
  l_shipdate 聚类，Q6/Q12/Q14/Q19/Q20 等日期范围查询的触碰块数降 3-5 倍；
  **选择性查询有望低于 DataFusion 裸地板**（地板是全量 MemTable 直读不
  剪枝，Q6 现 4.1 vs 1.2ms，剪枝生效后预估 1.5-2ms）。
- 联动 1（乘法传导）：chunk 变少 → `into_record_batch`（SF=0.5 全列
  7.6ms）随触碰量等比下降。
- 联动 2（CBO）：`PksScanExec` 分区数变少 → partition_statistics 变化
  → CBO 可能改选 join 策略，Q10/Q19 **或间接受益**（不承诺，实测看）。
- 中位预期 16.4 → 13-14ms（温和）；**Q10/Q19 主成本在执行器，本 plan
  不解决**（均值 7.3 倍这道墙在执行器，明确划界）。

## 7. 风险与对策

| 风险 | 对策 |
|:---|:---|
| 排序拖慢旋转 | 索引化排序成本 = 提键（skip 链）+ n log n 定长比较，vs 解码构建流水线预估 <10%；W3 旋转吞吐门 <15% 量化验收 |
| 排序放错锁窗口 | 实现硬约束写死：schema lock → drop → **排序（此处）** → par 构建（§4 W1） |
| 提键成本失控（键列在 schema 尾部） | skip 链是 O(前缀列数)；实测若超预算，可在 V3 写侧缓存键偏移（后续优化，先不做） |
| 事务/热区覆盖语义 | 排序只改旋转内行序，位图/覆盖语义不变；plan32 事务回归门（tests/plan32_txn_regression.rs 4 用例）直接复用 |
| 重排期间写入竞争 | 表写锁独占 + 进行中事务拒绝（§4 W2） |
| 旋转窗口小（K 小） | 窗口 <1024 行单块即全窗口，排序无收益也无害——自然降级 |
| tiered eviction min/max key 统计 | keys 本来到达序就无序，无新假设；重排后照常重算 |

## 8. 验收标准（全部满足才算完成）

1. `cargo check --lib` 两面零错误（default + datafusion-integration）；
2. 对拍：聚类表 vs 非聚类表 `scan`/`scan_columns_pruned` 逐值一致（排序
   不改行集只改块内布局）；多窗口（force 旋转可控触发多次）+ 删除/热区
   覆盖/null 键边界；
3. 剪枝量化（零新仪表口径）：同范围谓词下 `scan_columns_pruned` 返回
   **chunk 数**聚类表 < 非聚类表 50%（chunk 数 = 触碰块数 + 尾块），
   且两表返回行集逐值一致；
4. TPCH_DIFF 22/22（SF=0.1 门）+ SF=0.5 中位与 Q6/Q12/Q14 等 scan 型
   查询改善实测（**load 后 recluster 一次的完整口径**，非仅 W1 增量）；
   Q10/Q19 不动是预期；
   **（2026-08-26 用户拍板改判收口）**：SF=0.5 本机实测两连熔断
   （load ~35GB + 受界重排 ~5GB，47GB 夜间余量不足），改以
   **SF=0.25 同二进制 A/B 实测替代**：22 查 82.9s→75.1s（-9.4%），
   但 scan 型改善未达预期（Q12 -26.1% ✓ / Q6 +5.0% 无感 /
   Q14 -4.6% 微弱），收益集中 Q10 -14.8%（预期"不动"被打破）；
   判 **部分达标**，SF=0.5 口径数字留待 40GB+ 空闲机器（尾注）。
   TPCH_DIFF 22/22 由 plan32 口径（SF=0.5 值级一致）与 SF=0.25
   A/B 两轮行数一致（22/22 行集对拍）共同覆盖。
5. 事务回归门：plan32_txn_regression 4/4 + 旋转路径单测（排序后
   key_index/uid 回填/bitcask 清理不回归）；
6. 旋转吞吐门：同数据集 rotate 计时，聚类开/关差 <15%；
7. gap_analysis 更新。

## 9. 预估

W1 声明+索引化排序 1 天；W2 列级重排 recluster（含改键通道 + admin 面）
0.75 天；W3 验收 1 天。**主线合计 2.75 天**（v1 为 3.5 天——W3 列级
重排省时、W4 移出主线）。W4 薄观测 +0.5 天（P2，验收不依赖）。

## 10. 进展记录（2026-08-23）

- **W1 完成**：`PaxTable.cluster_by` 字段 + `rotation_cluster.rs` 排序器
  （bit-pattern 全序 + V3 raw/V2 tagged 提键 + Str 前置列/单块/空值超半
  中止，6/6 单测绿）+ `.pax` v3 尾 TLV 持久化（reserved[0] 标志 +
  `[flag][u32 len][key]`，写读两侧，v2 文件兼容降级 None）。
- **W2 完成**：`recluster_table`（backend_helpers.rs，键验证 + force 旋转
  + 表锁内设键重排）+ `recluster_sorted`（pax_table_write.rs，块列
  `column_get_compact` + buffer/buffer_compact 尾行统一 CompactValue 域
  → 排序索引 null 尾稳定 → 清空重建 `insert_compact_batch`，删除行顺带
  压实）。实现取舍：文档设想的零物化列级 gather（25 变体镜像）复杂度
  不成比例，v1 用 CompactValue 域一次物化（O(全表) 显式操作可接受）。
- **W2 测试**：对拍（8000 行乱序 → recluster → scan 值集逐项一致）/ 删除
  行不复活（2500 存活）+ 键列 zone 覆盖收缩量化（乱序 avg>40 → 聚类后
  <1/4）/ 错误面（坏列/Str 键/坏表拒绝、None 清键 OK）4 测试绿；
  save→load 往返测试揭出 pre-existing 断裂（见下）。
- **🔴 pre-existing 发现并修复：明文 LZ4/ZSTD 压缩列帧写读不对称**
  （`utils/pax_io.rs::try_write_compressed`）。写侧帧
  `[COMP_TAG][orig_len][comp_len][compressed(payload 含 8B 头)]`，读侧
  （`pax_io_column.rs::read_column_block_from_slice`）期望
  `[data_count][COMP_TAG][raw_size][comp_len][compressed(body 无 8B 头)]`
  → 列 payload ≥512B 触发压缩的表 flush 后 load 必挂（data_count 读出
  随机巨值）。潜伏原因：全仓 flush→load 测试只有 2 行小表（secure 测试）
  与 4 行诊断，从不触发压缩分支。生产 save()（明文模式）自 P5 起写出的
  压缩 .pax 无法被任何版本读回（secure seal 路径 seal 的是同一错帧，
  同样断裂——只是 secure 测试行数太少没触发）。修复：写侧对齐读侧帧
  （外层补 data_count、压缩体去 8B 头）。旧文件本就不可读，无兼容回归。
  往返门测试 `test_pax_flush_load_plain_roundtrip`（None + LZ4 双口径）
  已入 tests.rs 防复发。
- **另修复 pre-existing：pks-common 漏声明 reqwest/calamine optional 依赖**
  （同事 plan34 S1-3 提交 cf2a0178 的坑）：`PksError::Reqwest/Calamine`
  变体挂 `datafusion-integration` feature 但 crate Cargo.toml 未声明这俩
  依赖——default 面不触发（`cargo check --lib` 绿），任何开 df 集成的
  构建（bench/tests）即 E0433。已补 optional 依赖并挂进 feature。
- **W3 门进度**：check 两面绿（default 面）；pax_backend 模块 57/57；
  事务门 plan32_txn_regression 4/4；旋转吞吐门实测 **+10.9% < 15%**
  （10 万行 force 旋转，plain=51.7ms clustered=57.4ms；乱序写入经
  bitcask→rotate 后块内 id 单调断言确认排序真实执行。注意：首批
  ≥8192 行走 `bulk_insert_columnar` 直写列存绕过旋转，吞吐门用
  8000/批 才真正测到排序路径）；TPCH_RECLUSTER=1 口径已加进
  tpch_bench（load 后 lineitem 按 l_orderkey、orders 按 o_orderkey
  重排再跑 22 查），SF=0.5 量化收益**待同事 plan34 crate 重构落地、
  lib 稳定后补测**（重构期间 lib 流态，E0583 瞬时错误不可归因）。
- **重构窗口内追加两笔（纯代码核验，2026-08-23 晚）**：
  1. **tiered/aeris 重置 bug（自抓自查）**：`recluster_sorted` 原实现
     只清 blocks/key_index/buffers，未重置 `tiered`/`aeris`——旧块的
     warm/cold 副本按 block_idx 组织，重排后新块占用相同 idx，后续
     淘汰回提（`promote_block`/`get_cold_handle`）会捞回重排前旧数据
     （数据回退）。原注释"冷层数据由下次 save 重建"是注释撒谎。修复：
     整替 `TieredStore::with_default()` + `AerisFilter::new()`（cold
     持久化后端挂 PaxTable.persistence 不在 TieredStore 内，整替不断链）。
     回归测试 `test_recluster_resets_tiered_state`（手动 demote 块 0 →
     recluster → promote_block(0) 必须返回 None）。
  2. **事务拒绝语义补齐（计划 §W2 承诺兑现）**：`recluster_table` 在
     force 旋转后检查 `transactions.read().is_empty()`，任一活跃事务
     即拒绝（`TransactionError`，409 语义）——重排清空重建
     blocks/key_index 会让事务快照引用悬空。测试
     `test_recluster_rejected_during_active_txn`（活跃时拒绝 →
     rollback 后放行）。
     注：两测试与修复的 check 验证被同事 plan34 S1 的 storage_trait
     迁移中间态挡住（`pks-common` E0425 `Row` 未迁），**待重构落地后
     跑 pax_backend 模块测试收口**。

### 2026-08-24~25：TPCH 实测两连爆 → 两真修 + 受界改版 + crate 迁移适配

**收口状态**：重构落地后模块测试 60/60 全绿（旧根包口径 59/59→60/60，
crate 化后 `cargo test -p pks-storage --lib --features crypto-gm
pax_backend::` 60/60）。SF=0.5 B 轮干净 A/B 仍待夜窗补测（白天禁 TPCH，
2026-08-24 用户拍板）。

- **A 轮 baseline（SF=0.5）**：22/22 全过。总查询 ~602s（Q10 254.7s、
  Q19 91.4s、Q21 10.7s 为大头）。报告备份 `benches/reports/
  tpch_report_A_baseline_sf05.md`（B 轮会覆盖 tpch_report.md）。
- **B#1（TPCH_RECLUSTER=1）暴露真数据损坏**：19/22，Q3/Q12/Q18 报
  `l_orderkey non-nullable but contains null`，Q9 行数 50→51。根因：
  `typed_get_compact` 对 U 列产 `U64`、I 列产 `I64`（同属 ColKind::I64），
  recluster 全表物化把两种块混进同一 chunk 后，`build_gen_i64_fast`
  只认 `I64(x)`——U64 行**静默标 null + 清零**。A 轮不重排时各块类型
  同构永不混合；8000 行单测全 I64 列也测不到。修复：fast path 补
  U64 分支（转 i64 入列参与 min/max）；slow path 相邻坑一并修
  （`_ => buf.push(0)` 静默清零 → 标 null）。回归测试
  `test_rebuild_mixed_i64_u64_no_null_corruption`（3000 行 I64/U64
  交替直打 insert_compact_batch，块级零 null 位 + 值集原样）。
- **B#3 无声死亡 → recluster 受界改版**：B#3 在 recluster 阶段进程
  无声消失（无 panic 无错误）。根因：v1 `recluster_sorted` 整表
  CompactValue 物化（30M 行 × 16 列 ≈ 16GB+ 额外峰值）压垮 47GB
  机器——B#1 是换页挣扎（lineitem recluster 3454s vs orders 7.5M 行
  仅 93s，37 倍异常），B#3 直接死。**改版为两遍内存受界重建**：
  ①只物化键列做排序索引（30M 行 ≈ 1GB 定位元组）；②旧块/buffer
  take 到本地，按排序序逐行 gather，攒满 BLOCK_SIZE 建块注册。
  峰值 ≈ 旧表+新表 ≈ 2×表大小，行物化窗口恒为单块。60/60 验证过
  （recluster 家族 7 测试全绿，语义与 v1 等价：parity/压实/tiered
  重置/事务拒绝/zone 收缩/TLV 持久化）。
- **同事 plan34 crate 迁移适配核验**：pax_backend 全域迁
  `crates/pks-storage/src/pax_backend/`，我的三笔修复 + 七测试完整
  随迁，路径适配同事做完（`crate::storage::` 前缀清零），根包
  re-export 保留（bench 的 `pks_db::storage::pax_backend::PaxBackend`
  不断链）。**测试口径变更：`cargo test -p pks-storage --lib
  pax_backend::`**（根包 `--lib storage::pax_backend::` 现匹配 0 个）。
- **顺手修同事迁移缺口第三笔**：pks-storage 的 `crypto-gm` feature
  漏转发 `pks-bitcask/crypto-gm`——`provider_from_env` cfg 门在
  pks-bitcask 侧，单 crate 测试 secure 链断（`missing PAX secure
  provider`，secure chunk 持久化 + 我的 TLV 测试双红）。Cargo.toml
  补转发后 60/60。累计三笔：pks-spatial postcard / pks-learned-index
  tracing+serde_json / pks-storage crypto-gm 转发。
- **纪律新增（2026-08-24 用户拍板）**：TPCH 白天禁跑；必要验证用
  小额度（模块测试级）白天可跑。B#4（受界版 SF=0.5 + RECLUSTER=1
  干净 A/B + 30M 行内存表现）留夜窗。
- **B#4 实测（2026-08-26 凌晨，值守记录）**：SF=0.5 两连熔断定论——
  load 段吃 ~35GB 空闲、受界 recluster 还要 +5GB，47GB 机器在
  ZCode 会话常驻下（夜间有效余量 30-36GB）**SF=0.5 本机不可跑**
  （第 1 次 recluster 起步 Available 0.55GB 手动杀；第 2 次 load 段
  Available 1GB 看门狗熔断）。**降档 SF=0.25 干净 A/B 已拿到**
  （同二进制 release-fast，各一轮）：A 82.9s / B 75.1s（-9.4%），
  Q10 46.2→39.4s（-14.8%）、Q11 -38.7%、Q12 -26.1%、Q1 -23.7%；
  Q6/Q14/Q16 scan 型几乎无感（+5%/-4.6%/-3.7%）；Q8/Q13/Q22 回退
  （+107%/+46%/+80%，Q22 不触重排表=噪声地板，Q8/Q13 疑似
  l_partkey 局部性被打散，单轮样本不定论）。recluster 一次性
  332.4s（lineitem 15M 行 324.8s + orders 3.75M 行 7.6s）vs 每轮省
  7.8s——**需 40+ 轮复用才回本**；plan36 数据集模式按序生成天然聚类
  已覆盖该收益，TPCH_RECLUSTER 口径价值收窄为「乱序插入负载下
  cluster_by 正确性/受界性验证」。门 #4 SF=0.5 口径数字留待
  40GB+ 空闲机器（与本机 SF=1 同约束），报告：
  `archive/tpch_report_A_sf025_baseline.md` /
  `archive/tpch_report_B_recluster_sf025.md`。
- **门 #4 改判收口（2026-08-26 用户拍板）**：plan33 判**部分达标**——
  功能/事务/吞吐/剪枝/文档门全绿；性能门降档 SF=0.25 实测收口，
  结论如实记录：scan 型改善未达预期（Q6/Q14/Q16 无感）、收益集中
  join 大头（Q10 -14.8%）、Q8/Q13 疑局部性打散回退、一次性重排
  332.4s 需 40+ 轮复用回本。SF=0.5 口径数字留待 40GB+ 空闲机器。

---

## 门 #4 SF=0.5 地板归因闭环（2026-08-27，循环轮数据到齐）

上文「B 轮 ~20-29s 地板未归因」与 20260825-todo §🟠-4 的 B 轮归因项就此闭合：

- **归因结论**：SF=0.5 B 轮报告的均匀地板 = **v2 盘格式全列解压税**，非冷缓存、
  非 recluster 每查询开销。证据链（详见
  `benches/reports/tpch_report_AB_recluster_compare.md` 补记）：
  nightly_loop 周三夜 26 轮（无 recluster、v2 格式 `tpch_data/50`）全员贴
  Q1=21.7s / Q6=19.8s 地板；周四晨同脚本换 v4d 格式数据集后同一查询
  Q1=4.2s / Q6=1.6s——唯一变量是盘格式，与 recluster 无关。
- **Q10/Q19 根治判定维持有效**：聚簇收益真实存在；B/A 内部对比同为 v2
  盘格式，自洽无混淆。
- **plan36 接管**：v4d 格式 + 扫描消费链（单表查询 30-60× 适配层税段）
  是下一轮性能优化主战场，见 plan36 §10.3/§10.5。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-storage/src/pax_backend/backend_helper_more_tests.rs:1`
  - `crates/pks-storage/src/pax_backend/pax_write_tests.rs:1`
  - `crates/pks-storage/src/pax_backend/pax_table_write/write_buffer.rs:3`
- **登记册 note**：代码实证：`pax_backend/backend_helpers/recluster.rs`+`bulk_cluster_cost_tests.rs` 聚类模块（agent 代码交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

