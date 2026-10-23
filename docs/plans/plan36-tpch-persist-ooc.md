# Plan 36 落账：TPC-H 物化复用 + 全链路有界内存 + FSST——SF=3 稳、SF=5 冲

> 状态：S0/S1a/S2/S3/S4 代码全部落地并分段提交；S1b（FSST）按计划延后；夜间爬梯待窗口。
> 计划原文：`.zcode/plans/plan-sess_970ff85e-ad1c-4b07-b3e6-bea7c928021a.md`（三轮审计后定稿）。

## 1. 四条本质（定稿计划的核心论断）

1. **列存库不在链路上物化行式中间态**——旧路径 json! 树占 SF=3 峰值 ~90%（36GB 量级）。
2. **内存不变式 O(chunk) 四路成立**：load（流式物化）/ scan（lazy 块解压）/ 执行（FairSpillPool 溢写）/ diff（流式地板）。
3. **一次物化终身复用**：marker 指纹（gen_version + SF + codec + 8 表行数）命中即跳过生成。
4. **TPC-H 高冗余**：列存 + Zstd 后 SF=3 全集 ~1-2GB，page cache 可常驻。

## 2. 交付记录（分段提交）

| 段 | 内容 | 提交 |
|:---|:---|:---|
| S0 | 看门狗 `\Memory\Available Bytes` 口径（FreePhysicalMemory 不含 standby list，mmap 重负载误杀健康轮） | bb9d944f |
| S1a 前置 | `pax_stream.rs` 流式 writer（`PaxStreamTableWriter`：push_row → 1024 行块 Zstd 落盘 + 旁路 `.pax.idx`）；roundtrip 测试 4/4 | bb9d944f |
| S2 | 惰性块扫描 opt-in 全链路：`PaxBackend::open_path_lazy`（mmap + idx 按需解压单块即弃）+ `scan_columns_iter` + 流式 `PksScanExec`；eager-vs-lazy 差分测试为验收门 | 3add4ac5 |
| S1a/S3 接线 | `PksDbBuilder::with_pax_lazy_open` + `PksDb::open_path_lazy`（含 recover_from_disk）+ `PksSessionContext::new_with_runtime`（FairSpillPool + DiskManager） | 6dc9aae5 |
| S1a+S3+S4 bench 面 | `tpch_dataset.rs` 8 表流式物化 + 指纹复用；bench dataset/lazy/溢写环境默认开；diff 八表流式化 + 同源地板；**首物化 rename 句柄死锁终修（直写 final_dir）** | d4523bd2 |
| S1b FSST | **未做**（计划内可延后：不及字典+Zstd 基线则回退，需实测数据说话） | — |

## 3. 关键工程发现（排障证据链，防复踩）

### 3.1 builder.build() 不做恢复 → 必须 open_path_lazy

`PksDbBuilder::build()` 不调 `recover_from_disk`（entity_graph / AUTO_ID / 向量索引不恢复）；只有
`PksDb::open_path` / `open_with_config` 做。bench 若 builder 直连开库 → entity_graph 空 →
DataFusion catalog 表全 not found。`open_path_lazy` = builder lazy 分支 + recover，与 open_path 对偶。

### 3.2 create_table 系统列注入 → entity 回读

`PksDb::create_table` 自动尾追加 `_pks_uid`（String, nullable）+ `_pks_owner` 两列。物化 writer 若用
原始 8 列 entity 写 .pax，open 时 schema 10 列 vs 数据 8 列错位 → "PAX field name truncated"
（eager 读侧按 schema 列数跳字段名表）。修法：交接库 create_table 后 `db.get_entity()` 回读含系统列
的 entity 再写文件；`push_row` 对缺失字段补 Null 的语义顺带覆盖系统列。

### 3.3 首物化 rename Access Denied → 直写 final_dir（终修）

**现象**：SF=0.01 首次物化 8 表完成、marker 落盘后 `rename(0.tmp, 0)` 6 次重试全 PermissionDenied；
两跳 staging rename 第一跳同样失败。进程退出后手动 rename 必成功。
**排查**（句柄猎手脚本实测）：进程存活期间数据集**文件**句柄全部可独占（free），**目录**句柄锁定；
进程退出后全部 free。锁定者 = bench 进程自己——schemas 交接库（`PksDbBuilder::persistent` 开库
create_table ×8 后 drop）的 drop 链上有组件（audit writer / 冷分层后台等持 storage Arc）存活期
长于主流程，钉住目录句柄。修引擎 drop 链超出 plan36 范围（且涉及同事 WIP 域）。
**裁决**：放弃「tmp + 原子 rename」，直写 final_dir；**原子性改由 marker 承担**——marker 最后落盘，
崩溃中断 = 指纹不匹配 = 下轮自动重物化，正确性等价。代价仅崩溃后旧数据集不保（夜间单进程串行
作业，可接受）。旧方案残留（`{sf}.tmp` / `{sf}.staging*`）在物化头部 best-effort 清理。
**验证**：首物化 22/22 + 二跑指纹命中 0.2s 开库 22/22；目录无 tmp 残留。

### 3.4 TPCH_SF 桶名与行数倍率

`TPCH_SF` 是乘数语义（=1 → 真规范 SF=0.01，lineitem 60 万行；=0.01 → 6000 行功能口径）。
数据集桶名必须 `sf_scale() as u64`——早期 `parse::<u64>("0.01")` 失败落默认 1，桶名与行数错位，
marker 永不命中。

### 3.5 diff 有界化 + 同源地板

diff 模式 8 表改走 `gen_X_stream` 流式生成器（RNG 调用序列逐位复刻旧 Vec 版，数值不变）；
地板 MemTable 从 db `scan_columns` 回读（`columnar_chunk_into_record_batch`）——同源自证：
存储 → Arrow 的偏差在两侧对称抵消，不引入第三套解码。旧 `json_col_to_arrow` 仅剩 DataFusion
地板臂使用。

## 4. 三轮审计修正记录（定稿过程）

- **第一轮（初稿）**：物化复用 + lazy 扫描 + out-of-core 主干。
- **第二轮（上帝视角审计）修正四点**：①看门狗 FreePhysicalMemory → Available Bytes（防 mmap
  误杀）；②lazy 改 opt-in（不动 `open_path` 默认语义，持久化/恢复路径 blast radius 归零）；
  ③补 schemas 交接步骤（open_path 对称读 schemas/*.json，缺这步 open 即炸——后实测又发现
  §3.2 系统列一层）；④SF=0.5 定性为**重定基线**（旧数字含引擎写入路径局部性，不直接可比，
  报告写明方法论断点）。
- **第三轮（否决清单复核）**：对否决项逐一查现成 crate 可用性 → ALP 等 crate 不成熟（记 Future），
  FSST 降级为 S1b 可延后（字典+Zstd 基线已够 SF=3），无翻案项。

## 5. 思想谱系（青出于蓝的出处）

| 本计划机制 | 经典对应 |
|:---|:---|
| stable 磁盘基线 + WAL delta 内存承接 | TiFlash DeltaTree（同构认知） |
| mmap + 旁路 `.pax.idx` 偏移/zone map | Parquet page index 同构 |
| marker 指纹跳过生成 | 构建系统增量编译（指纹 = hash 版 build cache） |
| FairSpillPool + DiskManager | DataFusion out-of-core 标准面（DF54） |
| 流式生成器逐位复刻 RNG 序列 | 差分测试的可复现性契约 |
| FSST 字符串编码（S1b） | Lance / DuckDB 字符串列压缩实践 |
| 解压避免微缓存（stretch，未做） | RocksDB 未压缩块缓存先例 |

## 6. 变异裁决（与经典方案的差异及理由）

1. **lazy 是 opt-in 而非默认**：经典系统（Parquet reader 等）天然 lazy；我们存量 `open_path`
   eager 语义被持久化/恢复/增量检查点多处依赖，改默认 = 大爆炸半径。opt-in 保零破坏。
2. **直写 final 放弃 rename 原子性**：经典物化（build 系统、Iceberg 等）用 tmp+rename；我们在
   Windows 目录句柄迟滞现实下改为 marker 收尾承担有效性（见 §3.3），语义等价、实现更稳。
3. **diff 地板同源回读**：经典对拍用独立参考实现；我们用同源 scan_columns 回读，牺牲"独立实现
   交叉验证"、换取"存储→Arrow 偏差对称抵消"——DataFusion 官方地板臂仍在（TPCH_DEBUG），独立
   交叉验证能力未丢。
4. **扫描侧分配不进 FairSpillPool 账**：诚实备注口径差（DF 池只管执行算子），报告分开记录。

## 7. 否决清单（存档）

- json!/HashMap 行式中间态全量物化（旧路径，峰值根因）——否决。
- DSQP Insert 行批加载进 bench 链路（plan25 所有权禁触清单内）——否决。
- recluster 默认开（按序生成天然聚类已够；recluster 是 O(全表) 人工通道）——否决。
- ALP 列压缩（alp crate 未成熟 / arrow-rs PR 未合）——Future。
- FSST 前置（S1b 延后：先拿字典+Zstd 基线，数据说话再上）——按计划延后。
- Parquet 控制组 / DuckDB 臂 / 微缓存——可选臂，实测成瓶颈才开。

## 8. 验证证据链

- `pax_lazy_tests`：7/7（lazy 全链 + eager-vs-lazy 差分验收门）。
- `pax_stream` 4 + `pax_incremental` 12 + `pax_parallel` 3（S1a 前置提交时点）。
- `pks-storage pax_backend::`（crypto-gm 口径）：60/60。
- tpch_bench SF=0.01（dataset+lazy 默认口径）：**首物化 22/22；指纹命中二跑 0.2s 开库 22/22**。
- `cargo check --lib` 绿门全程保持。

## 9. 未竟事项

- **S1b FSST**：fsst crate v10、`ColumnEncoding::Fsst`、两遍物化、marker 含 codec 版本；roundtrip +
  压缩比双单测，不及字典+Zstd 基线则回退。
- **夜间爬梯**（22:00 后，看门狗已换 Available 口径）：SF=1 冒烟（dataset+lazy 全链首次规模化）→
  SF=0.5 重定基线 → SF=3（验收线）→ SF=5（冲刺）。nightly_sf05.bat 仍指向 D:\pks-cache 旧二进制
  （plan34 前哈希 + 无 dataset 模式），跑前须更新 BIN_NAME/参数面。
- **方法论件**：每档预热首跑不计 + N 轮中位数；报告补峰值 RSS + 22 查询几何平均 + 非官方声明。
- **交接库 drop 链目录句柄迟滞**：根因组件未定位（audit writer / 冷分层嫌疑人未逐一排除），
  本计划用直写绕过；若后续有人在 Windows 上做目录 rename 语义（备份/快照类功能）会再撞，
  建议立项排查 drop 链 Arc 存活期。

## 10. plan37 ①~④ 追记：解压三连（2026-08-26~27 凌晨实测）

### 10.1 改动清单（按落地顺序）

| 编号 | 内容 | 关键文件 |
|:---|:---|:---|
| ③ | 列级 rayon 并行解压 + `LazyChunkStream` 8 块 batch prefetch | `pax_io_column.rs`（两阶段）、`pax_lazy_stream.rs` |
| ④a | 投影懒解压：`read_block_projected` 跳非投影压缩列（帧头 `compressed_size` 精确跳）；缓存**查不写**防污染；`ColumnBlock::empty()` 零分配占位 | `pax_lazy.rs`、`pax_io_read.rs`、`columnar_store/block.rs` |
| ④b | **v4 定宽帧**（`PAX_VERSION=4`）：值流去 tag——定宽列 `[enc_tag=6][frame_len][phys][width][validity 位图][data 裸数组]`、变长列 `[enc_tag=7][…][offsets][bytes]`，每区独立 zstd；11 个核心 TypedColumn 变体走 v4，罕见变体（几何/网络/Uuid 等）回退老 tag 流；v1-v3 老文件读侧照旧兼容，v4 文件老读侧响亮拒绝 | `pax_io.rs`（写侧 `try_build_v4_frame`）、`pax_io_column.rs`（读侧） |
| 后续① | offsets 区 delta 编码（单调差分，高 3 字节恒 0 → zstd 压缩率大升）；读侧前缀和还原 | 同上两文件 |

### 10.2 验证证据链

- `cargo check --lib` 绿；`pax_lazy_tests` **13/13**（差分对拍含 Zstd/LZ4/None 三口径、投影、表外列 null、块边界、缓存开关、WAL delta 合并——v4 帧写读自覆盖）；`pax_stream` 4/4；fuzz 2/2（v4 分支 frame_len 下限/region 长度/offsets 不变量防恶意输入）；加密 `crypto-gm` 口径 17/18（剩 1 个 pre-existing：开 feature 后 provider 全局注册致"无 provider"场景失效）。
- **值级终局门**（新工具 `examples/pax_v2_v4_diff.rs`）：v2 vs v4d 逐块逐列逐值比对 **29297 块 × 19 列 × 55.6M 值全等**（含 keys/deleted/null 位图），42.4s。
- 排障两笔：转码工具 header 直拷须升 version=4（否则 v4 帧落 v2 文件，老读侧当非压缩流解析出垃圾）；夜间第一轮 e2e 17 ✗ 是误用了 08-25 的 stale 二进制（不识别差分 offsets），重编后 22/22。

### 10.3 性能数字（口径：SF=50 lineitem，30M 行，release）

**单线程分相（`q1_q6_phase_timing`，串行逐块）**——解压相：

| 口径 | 老 v2 全列 | v2+投影(④a) | v4d 投影(④a+④b+delta) | 总收益 |
|:---|:---|:---|:---|:---|
| Q1（6 列） | 15.4s | 6.3s | **4.3s** | **-72%** |
| Q6（4 列） | 15.0s | 4.4s | **3.3s** | **-78%** |
| 全列（17 列） | 15.3s | — | 13.0s | -15% |

文件体量：v2 1035.6MB → v4 1635.5MB（无 delta，1.58x）→ **v4d 1133.7MB（1.09x）**。

**e2e 22 查询（同二进制、同 TPCH_SF=50、同 lazy 开库，唯一变量盘格式）**——行数 22/22 全等：

- 总墙钟 **101.5s → 90.2s（-11.1%）**；大头在 lineitem 重扫型 JOIN：Q8 -25.8%、Q10 -25.2%、Q19 -21.5%、Q9 -20.4%、Q17 -19.2%、Q20 -19.3%、Q15 -18.3%、Q14 -17.9%、Q3 -14.3%。
- Q1 仅 -1.2%：e2e 里 32 分区并行后解压已非瓶颈（5.5s 内聚合为大头），与分相口径一致——v4 收益集中在解压曾是瓶颈的查询。
- 回退项：Q22 +62.8%（绝对值 +0.34s，小查询噪声级）、Q5 +11.1%、Q6/Q7/Q11 ±3% 内。

### 10.4 未竟

- v2 存量数据集仍在生产路径（新写默认 v4，老文件兼容读）——生产库升级无迁移，但 tpch 基准数据集需重物化才吃到 v4。
- offsets delta 后残差膨胀 1.09x 主要来自高基数长文本列（l_comment 的 bytes 区），字典编码（低基数列）管不到它，ROI 有限暂后置。
- Q22/Q5 回退是否为噪声：N 轮中位数口径（plan36 §9 方法论件）尚未执行。

### 10.5 裸地板对照：差距切分（2026-08-27 凌晨，同二进制 SF=50）

`TPCH_FLOOR=1` 同数据同 SQL 直喂 DataFusion MemTable（绕过 PKS 存储/适配层）——22 查询行数对拍 21/22（Q15 地板 1 vs PKS 0，pre-existing 分歧，v2 口径同为 0，非本轮引入）。

- **地板总量 7996.6ms vs PKS-v4d 90241.5ms = 11.3 倍适配层税**。
- 税分布：单表扫描/聚合型最重（Q1 63.4x、Q11 53.9x、Q15 36.9x、Q6 33.4x、Q19 32.5x、Q22 30.9x、Q12 27.7x、Q14 27.1x、Q20 24.1x），JOIN 复杂型接近地板（Q16 3.2x、Q9 4.1x、Q2 4.2x、Q7 4.4x、Q18 5.5x）。
- **结论：当前总差距 = 适配层税（~11x）× DataFusion 引擎税（vs DuckDB ~3-8x）。DataFusion 地板远未触顶，下一轮优化目标 = 扫描消费链（单表查询的 30-60x 段）**：29297 个一 chunk 分区模型、ChunkColumn→Arrow 转换链、执行计划侧开销——Q1 地板 86ms vs 实跑 5.4s 的 5 秒构成是下一轮分相诊断入口。

## 11. 2026-08-28 白天归因：SF=100 冒烟夜两问题的根因与修复

冒烟夜（08-27 22:30 起）结果：物化 2.84GB 成功但 lineitem 60M 行耗时 6h59m
（2384 行/s），查询 4 ✓ / 18 ✗。归因结论（双根因，互相独立）：

### 11.1 物化 7 小时 = aeris.add_block 的 O(n³)（已修）

- **根因链**：`PaxStreamTableWriter::push_row` 攒满块后走 PaxTable 的
  `flush_buffer → register_block`，其中 `aeris.add_block` 每插一块就 `train()`
  **全量重建**分段线性模型（贪心分段 O(n)）——58594 块累计 O(n³) ≈ 3.4×10¹³
  次浮点运算 ≈ 7.2h，与实测 6h59m 吻合；orders 14649 块 ≈ 9min → 27.6K 行/s
  同样吻合（两表 11.6 倍速率差自洽）。08-26 白天 sf=30"3 小时轮"是同一病灶
  叠加并发干扰，不是孤立事件。
- **顺带确认的无用功**：流式 writer 的 chunk 表是即弃表，`key_index`
  （60M 键全量累积，GB 级内存）、`tiered.register_hot`、`block_dirty` 全部
  白做——物化期内存界也从"单块"漂移到了"单块+全量 key_index"。
- **修复**（`pax_stream.rs`）：push_row/finish 直接调
  `PaxTable::build_block_from_values`（同一构块函数，值保真度不变）后落盘，
  绕过 register_block 全家。修复后物化回到线性：SF=100 lineitem 预期从
  7h → ~10min 量级（orders 553s/14649 块的每块成本外推）。
- **SF=300 重估**：175.8 万... 更正：176K 块（180M 行）物化 O(n³) 外推
  ≈ 64h 不可行 → 修复后线性外推 ≈ 30-40min，SF=300 恢复可行。

### 11.2 18 ✗ = lazy 流 TLS 余量跨实例混流（已修，WIP 回归）

- **症状**：全部 "Column 'X' is declared as non-nullable but contains null
  values"，X 恒为各表 `nullable=false` 主键 i64 列；单表查询（Q1/Q6/Q15/Q22）
  全过，JOIN 查询全挂；同查询不同 SF 报不同列（非确定）。
- **数据侧洗清**（排除法实证）：Python 直解 `.pax` 字节（scripts/verify_forbp.py，
  v4/v5/zstd 老格式全帧型）抽验 SF=100 五表多块 + SF=3 五表多块——键列
  validity 位图全零、值流与 zone_map 逐值吻合，**盘上数据两种格式都干净**；
  决定性实验：昨夜二进制 + 08-26 的 SF=3 老格式数据集 → 同样 12 ✗ 同错 →
  与 v5 FORBP 帧无关（plan38 S1 帧格式本身无辜），锁定 08-27 20:26 的 WIP。
- **根因**：`pax_lazy_stream.rs` 批量解码余量存 `thread_local! LOCAL_STASH`，
  消费方中途放弃（JOIN 早停/LIMIT）后残留 ≤7 chunks；同线程下一**别的表**的
  流实例 next_chunk 弹到旧表 chunk → `columnar_chunk_into_record_batch` 按列名
  全 miss → 全 null 列。代码注释声称有"流身份 tag 门"但实现缺失（描述了
  修复却没写代码）。
- **修复**：TLS 方案整体废弃，stash 挪回流自身 `Mutex<VecDeque>`（锁只护
  push/pop 指针级临界区，解码仍在锁外 rayon——与被证伪的"锁内解码"模型①
  不同）。顺带规避 tag 门方案的第二缺陷：tokio 同线程两个**活流**交错调度
  时 tag 门会丢暂停流的余量（游标已越过 → 静默丢块）。归属流自身则混流/
  丢块都不存在，死流随 Drop 回收。
- **SF=3 vs SF=100 失败面差异**（10/12 vs 4/18）：SF 小时 tokio worker 上
  流切换次数少，TLS 撞车概率低——非确定竞态的规模效应，与溢写无关。

### 11.3 复验结果（2026-08-28 上午，修复后全绿）

1. `cargo check -p pks-storage --lib` 零错误、改动文件零告警 ✓
2. `pax_lazy_tests` **13/13**（含 `lazy_parallel_stream_no_dup_no_miss`
   无重无漏门、`batch_decode_throughput_lineitem`）✓
3. `pax_stream_tests` 4/4、`pax_format_fuzz_tests` 2/2 ✓
4. **SF=3 e2e：22 ✓ / 0 ✗**（同数据集昨夜二进制 12 ✗ → 修复二进制全过）——
   混流修复实证生效。
5. 待夜间窗口：SF=100 重物化（吃 aeris 修复，预期 lineitem 7h→~10min）
   + e2e 复跑。

### 11.5 SF=100 修复终验（2026-08-28 09:05 白天窗口，用户授权）

> 白天禁跑纪律的前提复核（用户拍板）：该纪律订立时 SF 档位 = 全表驻内存
> （SF=0.5 峰值 ~35GB、独占 2-3h）；plan36 后查询面 = 指纹命中 + lazy 开库
> + 有界内存，实测进程峰值 RSS 16GB（含 FairSpillPool 溢写池预算）、墙钟
> ~2 分钟——白天跑已无硬件理由。同事 08:13 起的 SF=300 物化同此口径。

- 二进制：07:38 构建（含 11.2 TLS 修复 + §9 方法论件）；数据集：指纹命中
  （benches/tpch_data/100，2.7GB，昨夜字节级验证过的同一份）
- **22 ✓ / 0 ✗**（昨夜同数据 4 ✓/18 ✗ → 全绿）——混流修复在 58594 块
  真实规模兑现，11.3 第 5 项"待夜间窗口"提前闭合
- 几何平均 2453.8ms；单查询最重 Q21 14.2s（昨夜同查询挂在 nullability）
- 报告归档：`plan36_sf100_fixverify_report.md`（tpch_report.md 会被并行
  的 SF=300 轮覆盖，先存副本）

### 11.4 遗留事项

- 修复落地文件：`pax_stream.rs`（直建块）、`pax_lazy_stream.rs`（stash
  挪回流自身）；验证工具 `scripts/verify_forbp.py`（.pax 帧级 null 审计，
  v4/v5/zstd 全帧型）。
- aeris.add_block 的 O(n) train 重训在**在线写入路径**（register_block）
  仍存在——大表持续写入时同样超线性。本修复只隔离了流式物化路径；在线
  路径的增量训练（或延迟训练/周期重建）单独立项。
- FORBP（plan38 S1）帧在 pax_lazy_tests/fuzz 中零覆盖（grep 无命中）——
  帧型正确性目前只靠 SF=100 数据集实证（11.2 节字节级验证）+ e2e。
  建议补差分测试（v5 帧 vs v4 帧同数据对拍）进 plan38 验收清单。

## 12. 计划-实现偏差声明（20260825-todo #20 补录，2026-08-28 落账）

> 三处 plan 原文与实现实况的偏差，此前未声明（20260825-todo 审计指出的
> 落账缺口）。均为**有意的工程取舍**，非缺陷；声明后本 plan 无未声明的
> 计划-实现偏差。

| # | plan 承诺 | 实现实况 | 取舍理由 |
|:--|:---|:---|:---|
| 1 | 八表物化**并行**（表间 par_iter） | **串行**逐表 for 循环（tpch_dataset.rs:280） | 单表内已是流式+rayon 块级并行（物化瓶颈在块内不在表间）；表间并行会把瞬时内存峰值乘以表数，违反 S1 有界内存主目标。串行换确定性内存界，吞吐由块级并行兜底 |
| 2 | 列级 zone map 剪枝进 lazy 路径 | idx 只带 key 区间，列级留 idx v2（pax_lazy.rs:12） | v1 剪枝（key 区间）已覆盖主键谓词的主场景；谓词过滤权威在 FilterExec（plan30 同语义），列级剪枝属增量优化非正确性缺口 |
| 3 | target_partitions/batch_size 可配 | 硬默认：target_partitions=CPU 核数（tpch_dataset.rs:342），batch_size 走 PaxStreamTableWriter 内部块界 | SF=100 冒烟夜实证有界内存达标（RSS 3.6GB/预算 24GB）——调优旋钮在当前负载无需求；暴露配置面反而扩大夜间基准变量 |

### 11.6 SF=300 首轮基线——已作废（测于 eq 过滤器丢失的错误数据上）

该轮 227.3s 基线在 `$eq` 过滤器静默丢失（§11.7）的超集数据上测得，Q21 溢出失败，
数字不可用。保留编号仅为防误引；有效基线见 §11.7。

### 11.6a 日期列 Date32 化（GEN_VERSION v2，Q21 修复前置）

原 §11.4 把 Q21 溢出归因于日期 Utf8 串——**该归因被 Date32 实验证伪**（Date32
化后 Q21 仍溢出）。日期列改 Date32 的真实收益：lineitem 物化 87min→43min、
数据集 8.62→7.99GB、Q1 类全列扫描提速 ~35%。改动：entity 4 日期列
`FieldType::String→Date`、生成器写 i64 日序数（`date_to_days`，Hinnant 算法，
1992-1998 全域对拍 datetime 验证）、`DATASET_GEN_VERSION 1→2`（旧数据集全部
指纹失效重物化）、DuckDB/floor 路径 Date32 适配。

### 11.7 真根因：lazy 表 `$eq` 过滤器声明 Exact 但从未执行（静默错误结果）

变体隔离（examples/q21_explain.rs）：A 纯 JOIN=300000 组（应 ~12157）——
CANADA 过滤未生效。直接证据：`SELECT COUNT(*) FROM nation WHERE n_name='CANADA'`
返回 **25（应 1）**。根因：`supports_filters_pushdown` 对 `$eq` 声明 Exact，
DataFusion 据此删除 FilterExec；而 scan() 的 lazy 流式路径只消费 RangeHint、
从不应用 eq_filters → 过滤器静默丢失（声明与执行的集合不一致，正是本函数
注释自己警告的"丢过滤器"形态）。行数 25x 膨胀使 semi/anti join build 侧
（54M 行 × s_name）击穿 Arrow i32 offset 域——Q21 溢出只是该 bug 的显性症状。

**修复**：lazy 表 `$eq` 改声明 Inexact（DF 保留 FilterExec 兜底）；eager 表
scan_filtered 真执行，维持 Exact。验证：CANADA count=1 ✓；SF=3 e2e Q11=3811、
Q21=89 与 floor 逐项相等 ✓；SF=300 e2e 22✓/0✗ ✓。
波及面：lazy 表所有含 `$eq` 的历史查询结果均为超集（Q3 c_mktsegment 等）——
静默错误结果，重于溢出本身。

### 11.8 SF=300 有效基线（2026-08-28，3 轮，正确数据）

三轮全部 **22 ✓ / 0 ✗**（含 Q21），Date32 数据集 7.99GB 指纹命中零生成税。
中位数（ms）：

| Q | 中位 | Q | 中位 | Q | 中位 | Q | 中位 |
|:--|-----:|:--|-----:|:--|-----:|:--|-----:|
| Q1 | 14593 | Q7 | 10799 | Q13 | 1968 | Q19 | 17546 |
| Q2 | 2234 | Q8 | 4426 | Q14 | 914 | Q20 | 4745 |
| Q3 | 4656 | Q9 | 9085 | Q15 | 1132 | Q21 | 14197 |
| Q4 | 2045 | Q10 | 9649 | Q16 | 1347 | Q22 | 514 |
| Q5 | 5066 | Q11 | 1602 | Q17 | 7465 | | |
| Q6 | 3202 | Q12 | 9222 | Q18 | 21327 | | |

- **22 项中位之和 147.7s**（正确数据，比作废基线快 35%——过滤生效削减了
  数据量）。波动 ≤±15% 无离群。
- Q11@SF=300 = 0 行为数据分布产物：阈值 = 总值×1e-4 → 相当于组均值×96
  （SF=3 时 ×0.96 → 3811 行；SF=3 floor 对拍 3811=3811 证引擎正确）。
- 已知残留：floor 侧 Date 转换修复后未在 SF=300 重跑 floor 对拍（floor
  MemTable@SF=300 内存超界；SF=3 对拍已锁语义）。

数据集 8.62GB 指纹命中零生成税，连跑 3 轮全部 **21 ✓ / 1 ✗**（Q21 确定性
Offset overflow，三轮溢出值 2147517756/2147533566/2147625990 各不同——
batch 波动型，与 §11.5 归因一致）。中位数基线（ms）：

| Q | 中位 | Q | 中位 | Q | 中位 | Q | 中位 |
|:--|-----:|:--|-----:|:--|-----:|:--|-----:|
| Q1 | 22269 | Q7 | 24544 | Q13 | 2208 | Q19 | 14110 |
| Q2 | 4358 | Q8 | 10391 | Q14 | 6632 | Q20 | 11318 |
| Q3 | 12447 | Q9 | 12001 | Q15 | 12894 | Q21 | ✗ |
| Q4 | 3011 | Q10 | 7269 | Q16 | 1488 | Q22 | 807 |
| Q5 | 6312 | Q11 | 2110 | Q17 | 11351 | | |
| Q6 | 3526 | Q12 | 27789 | Q18 | 30478 | | |

- **✓ 21 项中位之和 227.3s**（max/min 波动 ≤ ±15%，无异常离群）。
- 这是重定基线档（plan36 §9 方法论）在 SF=300 的首次落账；SF=50 口径的
  90.2s 基线继续有效（不同 SF 不可直接比）。
- Q21 修复（日期列 Date32 化）落地后应补跑该轮，预期 22/22。

### 11.9 正确性门进夜间脚本 + SF=1000 大数字采集（2026-08-28/29 完成）

**夜间脚本门控 5**（nightly_plan36.bat）：主基准发射前同步跑 `TPCH_DIFF=1
TPCH_SF=10` 值级对拍（内存库同源，3-5 分钟，mismatch 即 exit(1) 弃跑当夜）。
制度化 §11.7 教训：e2e ✓ 只代表不报错。

**SF=1000 仅物化采集——完成**（2026-08-29 00:20，lineitem 6 亿行，等效规范
SF=10）：`TPCH_MATERIALIZE_ONLY` 口径（看门狗在物化完成后终止进程，查询期
解耦）。结果：lineitem **600,000,000 行 / 585,938 块 / 20.76GB，物化
8862.9s = 2.46h（67,690 行/s）**，数据集全量 26.88GB，指纹 v2 落盘终身复用；
物化全程流式内存界生效。吞吐线性实证：SF=300 69.1K 行/s vs SF=1000
67.7K 行/s（偏差 2%）。ops 备注：MSYS bash pid 与 Windows pid 是同一进程
双视角，进程归属判定勿混用两套句柄（本次误判致误杀自己一轮物化）。

### 11.10 适配层税诊断计划（Task 2 开工档，待 cargo 窗口）

已知拆账（plan29 §9.3，SF=50 v4d 时代）：Q1 端到端 = 解压 80% / 列转换
15% / Arrow 5%。§10.5 三靶点状态：①一 chunk 一分区 → 已解（plan37 §9
分区合并 ≤32）；②ChunkColumn→Arrow 转换链 → 待测；③执行计划开销 → 待测。
Date32 + v5 FORBP 落地后拆账已过时，第一步 = cargo 窗口后重跑
`q1_breakdown`（SF=3/SF=10 各一轮）拿新五桶，再定第二刀（候选：zstd 换档
A/B——transcode 工具现成；FORBP 解码 SIMD 化；转换链零拷贝）。

**新五桶实测（2026-08-29，Date32+v5 数据集，单轮无预热口径）**：

| 桶 | SF=3（180 万行） | SF=10（600 万行） | 缩放 |
|:---|---:|---:|:---|
| 计划构建（逻辑+优化+物理化） | 各 ~2ms | 各 ~2ms | 平 |
| COUNT(*) 纯数行（零投影跳帧） | 23ms | 82ms | 3.6x ≈ 线性 |
| COUNT(*)+日期过滤 | 5ms（热跑） | 126ms | — |
| SUM 单列（1 列解压+转换+聚合） | 36ms | 243ms | 6.8x 超线性 |
| 全 Q1（7 列转换全链） | 155ms | 849ms | 5.5x 超线性 |

- **靶点状态更新**：①分区合并 ≤32 已生效实证（PksScanExec partitions=32）；
  ③计划开销 ~2ms 可忽略（排除）；②**列转换/解压链仍是绝对大头**——全 Q1 中
  列处理 ≈85%（SF=10：849-126≈723ms），与 v4d 时代"解压 80%"格局一致。
- SF=3→10 时间 ×5.5-6.8 vs 行数 ×3.3 的**超线性**待查（chunk 数增长下的
  per-chunk 固定成本累积 / L3 缓存压力嫌疑，SF=300 Q1=22s 是否同因）。
- **第二刀建议优先级**：①zstd 换档 A/B（transcode 工具现成、零代码风险、
  解压直接加速）；②FORBP 解码 SIMD 化（列处理主导下的吞吐上限）；③转换链
  零拷贝（工程量大，待 ①② 数字后再评估）。

**SF=300 lz4 档终验（2026-08-29，单轮口径，TPCH_CODEC=lz4）**：e2e
**22✓/0✗**，总 159.9s vs zstd 三轮中位 227.3s（§11.6）= **-30%**，与
SF=10 的 -31% 一致（收益随 SF 稳定保持，超线性归因外推兑现）；磁盘
7.5GB 与 zstd 档持平（零代价）；查询期 free 最低 23.3GB（池 24GB 级
预期内）。**Q21 首次 ✓（14.2s）**——zstd 档的已知✗（Offset overflow）
在 lz4 档未触发：块大小/边界不同避开溢出阈值的可能性大，属"规避"非
"根治"，zstd 档问题仍在（Q21 专项见 7561e43b 探针）。单点：Q1
15.4s（e2e）/17.9s（breakdown 冷跑）vs zstd ~22s。

**扫描路径两刀 + 热点终定位 + 真凶一击（2026-08-29 第三/四轮）**：
**最终结果：SF=10 全链 4904ms → 1413ms（3.5x），Q1 521ms → 53ms
（10x），已反超 DataFusion 裸地板（1154ms）**，22✓/0✗ + 值级 diff
22✓ 双安全网。
历程（诚实记录，三刀才中）：
①S3 融合解码（u128 中转砍掉）+ lazy Arc 共享——0% 收益，但探针把
"每列 ~70ms"钉在解码供数侧（probes_stream_throughput 单消费者
492ms ≈ 全链 498ms）。
②S4 解包内核向量化（学 parquet bit_pack.rs：seq_macro 编译期展开
32 路 + bit_width 跳转表单态化；磁盘格式零迁移）——仅 -6%。
**然后微基准翻案：scalar 滚动累加器解包 6M 值只要 4.2ms——解包根本
不是热点**，70ms/列另有其物。
③S5 真凶：**FORBP 帧内 region 压缩写死 zstd，read_region 每列每块
一次 `zstd::stream::decode_all` = 每次新建 DCtx 上下文**。region 是
列×块粒度小负载（~1.4KB），一次查询 ~7 万次调用全是上下文分配税
（zstd 官方文档明确要求复用 context；TPCH_CODEC=lz4 只换老 enc_tag
4/5 路径的 codec，FORBP 帧内部 region 压缩不受它控制——这也解释了
lz4 换档对数字列主导的 Q1 帮助小、对字符串查询 -30%）。
修法：`read_region` 走 thread_local 复用 `zstd::bulk::Decompressor`
（8 行 helper）。效果：Q1 521→53ms、SUM 单列 121→15ms、探针单消费
者 492→93ms（32 并发 20ms）。
教训三条：A.**先微基准再优化**——S3/S4 两刀都打在"看起来热"的地方，
真热点（上下文税）不在解包循环里；B.**小负载高频调用看每调用固定
成本**，不看算法复杂度；C.对照路径要齐——若无 TPCH_FLOOR/DUCKDB
双锚点，3.5x 优化很可能又打偏。
遗留：S4 展开内核虽非胜负手（解包只占 4ms/列），保留（正确、更快、
无风险）；宽列（bw>32）走滚动累加器回退；DEC128 的 fused 宏复用同
一内核。三方对拍报告更新：PKS 1413ms vs DuckDB 684ms = 2.07x
（对地板反超为 0.81x'地板 1154ms——PKS 已快于把数据全量物化进
DataFusion 内存表的裸地板路径）。

**C 案谓词下推实验（2026-08-29 第五轮，默认关闭）**：把 FilterExec 的
`列 op 标量` 谓词下推 PksScanExec，chunk→Arrow 物化前行级裁剪（存活
bitmap；I64/F64/Date(ISO→days)/Str-Eq 四面；FilterExec 保底 Inexact，
裁剪精确幂等）。**值级 diff 22✓ 语义无伤，但 TPC-H 实测负优化：1516 vs
1413ms（-7%）**。归因：TPC-H 谓词高命中（Q1 l_shipdate<= 命中 98% 行）
——600 万次谓词求值的成本 > 裁 2% 行省的物化；Q4/Q20 的 0 行来自 join
后过滤而非 scan 谓词（下推对它们无效）。**谓词裁剪只在低命中（点查类）
负载赚**。处置：默认关闭，`PKS_PRED_PUSHDOWN=1` 显式开启（代码+语义
验证保留）。教训：S6/C 两案连续验证"结构性优化须按负载特征验，TPC-H
是高命中分析负载，不是点查负载"——用户"先裁剪后物化"直觉对点查正确、
对 TPC-H 型负载不成立，数据说了算。

**S6 攒批实验否决（2026-08-29 第四轮补）**：假设"物理块 ~1024 行 vs
DataFusion 标准批 8192/地板 1M——批开销千倍差"，在 PksScanExec 攒
chunk 至 64K 行再合并转换。**实测负优化：Q1 53→154ms（-3x）**。
归因：merge_columnar_chunks 的 Shared→owned 列克隆是 O(n) 实拷贝，
而 S5 除掉 zstd 上下文税后每批固定开销已经很小（5860 小批 × 微开销
< 64 大批的合并拷贝）。已回退单 chunk 直出（Q1 回 52ms 实证）；
merge_columnar_chunks 实现保留为 dead_code（+单测语义注释），供
C 案谓词下推的零拷贝版参考。教训追加：**批开销假设在"上下文税已
除"的前提下不成立——优化要按当前基线重验，不能沿用旧归因**。

**lz4 扶正为默认档（2026-08-29 落地）**：上述数据支撑下 codec_pair()
默认分支翻转为 lz4；目录约定反转——默认 lz4 落 {sf}/，zstd 对照档落
{sf}_zstd/（TPCH_CODEC=zstd 切换）。数据集迁移：3/10/300 的 lz4 档
就位为正主，原 zstd 档全量改名 _zstd 保留；50_lz4（plan37 转码旧物，
marker 不符）与 100_lz4（中断残留）删除。SF=3 新默认档冒烟 22✓/0✗。
历史基准引用注意：§11.6 及更早的 zstd 数字一律出自改名前的 {sf}/
目录（即现 {sf}_zstd），口径不受迁移影响。

**超线性归因（2026-08-29 四象限定案）**：上表 SF=3→10 的 ×5.5 超线性在 lz4
档消失（SF=3=164ms → SF=10=582ms，×3.5 ≈ 块数 ×3.38 线性）——**超线性 =
zstd 解压的规模效应**（工作集超缓存后解压缓存命中劣化），非 per-chunk 元数据
累积（纯数行桶两档均线性已排除）。两点推论：①SF=3 小档 lz4 反而略慢（164 vs
155ms，缓存内数据解压差异被淹没）——**lz4 收益随 SF 增大而扩大**，SF=300 的
Q1=22s 削减空间大于 -31% 线性外推；②热数据集默认档位改 lz4 有强数据支撑。

**第二刀① A/B 实测（2026-08-29，SF=10，q1_breakdown 同机同口径）**：

实施路径更正：pax_transcode 工具（plan37 时代）不认识 v4/v5 帧（"工具现成"
假设过时），改走物化器参数化——`TPCH_CODEC` 环境变量贯通 algo/marker/
目录后缀（tpch_dataset.rs），重物化 SF=10 lz4 档（246MB vs zstd 252MB，
FORBP 编码层已压掉大半熵，二次压缩空间小）。

| 桶 | zstd（两轮） | lz4 | 收益 |
|---|---:|---:|---|
| SUM 单列 | 243 / 261ms | 136ms | **-44~48%** |
| 全 Q1 | 849 / 886ms | 582ms | **-31~34%** |
| 磁盘 | 252MB | 246MB | ≈零代价 |

**结论：lz4 换档成立**——Q1 端到端稳定 -31%+、磁盘零代价；外推 SF=300
Q1=22s 有 ~7s 削减空间。遗留：①多查询面验证（Q12/Q18 等重扫型）与多轮
中位数口径；②lz4 档物化吞吐 80K 行/s vs zstd 67.7K（SF=1000 口径）——
热数据集默认档位取舍待拍板；③FORBP SIMD 解码（第二刀②）在 lz4 之上
还有多少空间，待 ① 铺开后测。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-storage/examples/zone_probe_tpch.rs:2`
  - `crates/pks-storage/tests/pax_v5_migrated_verify.rs:3`
  - `crates/pks-engine/src/memory_arbiter.rs:4`
- **登记册 note**：S0-S4落地(7/7测试);S1b FSST延后
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

