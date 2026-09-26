# BATCH-15 审计登记册（TPC-H 性能埋点 + 探针先行优化批：S1b FORBP 向量化解码落地 + 两项负结果封存，2026-09-21）

- 基线 commit: 工作区（与 BATCH-11/12/13/14 语料战役线并行，互不触碰——本册只辖 pks-storage 读路径 + benches/tpch_bench.rs + benches/reports/）
- 审核者 / 复核者: ZCode（用户挑战"架构优势体现在哪里/差距多大" → 埋点 → 探针 → 单刀 → 复测闭环）
- 范围声明: 用户要求"把 22 个查询也做埋点把性能消耗也给整上"+"根据你的建议开始处理"。本批先补可观测性
  （zone_map 跳块 / I/O 字节 / 逐车道解码计时三枚仪表），再以**探针先行**纪律逐刀裁决：
  zone_map 剪枝接线（负结果封存）、VAR zstd 默认值（A/B 后维持默认开）、
  S1b FORBP 快路径（正结果落地，geomean 1.53x）。全部结论有 file:line + 实测数据锚点。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | commit | 回归锚点 |
|------|------|-----------|------|------|--------|-----------|
| 15-🟢-1 | 🟢 | crates/pks-storage/src/pax_backend/utils/zone_map.rs（ZONE_MAP_SKIPPED/CHECKED） | **zone_map 剪枝无仪表**：`block_may_match` 已实现但 lazy 扫描路径从不调用，bench 无法证明剪枝是否发生（zone 跳/检恒 0/0） | 补 atomic 计数器 + `zone_map_snapshot/zone_map_reset` + `block_may_match` 内计数；mod.rs 导出 | 工作区 | benches/tpch_bench.rs 每查询 zone 跳/检列 |
| 15-🟢-2 | 🟢 | crates/pks-storage/src/pax_backend/utils/pax_lazy.rs（LAZY_IO_BYTES） | **无 I/O 字节读数**：列存 I/O 精简度无量化口径（"投影只拉需要的列"不可证） | 补 `LAZY_IO_BYTES` atomic + `lazy_cache_snapshot` 扩为三元组（块读, 命中, I/O 字节）；`read_block_projected` 切片后累计 `slice.len()` | 工作区 | bench 每查询 I/O读MB 列（mmap 口径） |
| 15-🟢-3 | 🟢 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（LANE_DECODE_NS/CALLS） | **解码成本无车道分解**：plan39 §S12 用 DF metrics 得出"解码占墙钟 18%"并据此把 S1b 降级——该口径漏计存储层解码，与线程缩放探针实测矛盾 | 新增读路径逐车道解码计时：列帧首字节 peek enc_tag + Instant 包裹 `read_column_block_v5_from_slice`，累计到 9 车道 atomic；`v5_lane_decode_snapshot/dump` 导出 | 工作区 | decode_lane_probe 探针（FORBP 90.3% → 4.5us/帧） |
| 15-🟢-4 | 🟢 | benches/tpch_bench.rs（QueryResult + 报告表） | bench 只有 elapsed_ms 单列，性能剖解不可见 | QueryResult 扩 decode_ms/block_reads/cache_hits/zone_checked/zone_skipped/io_bytes 六字段；三臂（PKS/floor/DuckDB）构造点全补齐；报告表扩列 | 工作区 | tpch_report.md / tpch_compare_sf2_20260921.md |
| 15-🟠-6 | 🟠 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（unpack_forbp，S1b 二期） | **FORBP 双中转**：一期快路径后仍走 raw 字节 Vec + fixed_raw_to_typed 二次解析（每值 3 遍内存流量）。FORBP 仍占解码 61.5%（4.8us/帧） | 整型/时间型 7 种 phys（I64/I32/U64/U32/Date/Time/Timestamp）直产 TypedColumn（`forbp_unpack_into` 泛型展开器 + cast 闭包），省 raw Vec 分配 + 字节回解析；DEC128（u128 值 + scale 前置）保留字节通用路径 | 工作区 | 同一组 FORBP 边界测试（值级一致）+ pks-format 参考对拍 |
| 15-🟢-8 | 🟢 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（deleted 位图解包） | **逐行 div/mod 位解包**：稳定块无删除是绝大多数，仍 1024 次/块循环（车道快照揭示块级残差占 decode 26.8%） | 全零快路径：一趟判零（128B/趟）后 memset | 工作区 | v5_ 16 测 |
| 15-🟢-9 | 🟢 | crates/pks-storage/src/pax_backend/utils/pax_io_column.rs（bitmap_to_nulls） | 同款逐行循环（有 validity 位图但该块无 null 的列） | 同款全零快路径 | 工作区 | v5_ 16 测 |
| 15-🟡-12 | 🟡 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（FSST 读臂符号表） | **Vec<Vec<u8>> 符号表**：每符号一个堆分配 + 逐 ref `symbols.get()` 边界检查间接层（车道快照：Q1 FSST 7.6ms 成最大单车道） | 扁平符号表：定长 8B 槽 × sym_count 单分配 + len 表并行，ref 解引用 = 一次索引 + 定长拷贝 | 工作区 | v5_ 16 测 |
| 15-🟠-14 | 🟠 | crates/pks-datafusion/src/pks_provider.rs（build_range_hints 三处）+ crates/pks-storage/src/pax_backend/pax_table_scan.rs（计数器） | **日期范围谓词从未剪枝**（Q15 zone 0/0 根因三层）：①AND 合取树不展开——filters.iter() 只认顶层单算子，`c>=a AND c<b` 整棵被丢；②bound_value 无 Date 臂（同函数注释谎称"同款 Date32 语义"——注释撒谎实锤）；③scalar_to_json 不认 Date32 | ①flatten_conjuncts 递归剥 And（深度上限 64）；②Date 臂：ISO 串 iso_to_days / Date32 字面量双形态 → NumericOrStr::I64（读侧 signed_int_of 已认 ColumnValue::Date，天然可比）；③Date32 → JSON 数值占位；④RangeHint 剪枝接入 zone 计数器（此前只有 DSQP eq 路径计数，0/0 是埋点缺失非未剪枝） | 工作区 | range_hint_date 4 测（between 双界/Date32/垃圾串不产界/**e2e 行为断言**：20000 行真实库 + 2030 窗口查询断言 zone skipped>0，1.21s 全绿）+ zone 47 + pruned 3。**e2e 已行为级证明剪枝生效**；墙钟量化因同事 pks-resp WIP 括号错误阻塞（structures.rs:543 unclosed delim——8:37 仍在活跃编辑的 plan47 chunk 化 WIP，非本批文件不代修），WIP 修复后补跑 bench（哨兵已挂） |
| 15-🟠-15 | 🟠 | crates/pks-storage/src/pax_backend/{pax_lazy_stream.rs,backend_impl.rs} | **lazy 流列级 zone 剪枝缺失**（bench zone 0/0 真根因）：build_lazy_stream 只折主键 key_range，谓词列（l_shipdate 非主键）hint 无人消费；TPC-H 全走 lazy 流 | col_hints 贯通（provider hints→字段索引换算→流构造→fill_batch_stash 解块后判定交空跳块）+ 计数器对齐；e2e 行为断言（20000 行真实库窗口查询 skipped>0）4/4 绿 | 工作区 | lazy 30 + storage 全量 1276 + df 591 |
| 15-🟡-16 | 🟡 | crates/pks-storage/src/pax_backend/pax_lazy_stream.rs（delta 检查）+ utils/pax_io_column.rs（bitmap_to_nulls 慢路径） | **delta 全覆盖逐 key HashSet 查询**：delta_keys 空时 all() 仍逐 key 查（Q21 3812 块×8192 keys）；**位图慢路径逐位 div/mod**（有 null 块三重开销） | delta 空短路（只读场景全免）；字节驱动外层推进 + 内层 8 位展开，尾字节截断 | 工作区 | lazy 30 + pax 722 + v5_ 17 |
| 15-🔴-17 | 🔴 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（cv_to_16b/z16_to_cv/parse_zone_map_v5） | **DEC128 zone map 丢 scale → 全表误剪 + SUM 值静默错误**：16B zone 序列化只装 i128 裸值（cv_to_16b `_` 丢弃 scale / z16_to_cv 硬编码 0），读侧 zone 语义 scale=0 × hint scale=2 → rescale 100 倍错位 → Q6 全表交空误剪（1172/1172 skipped），SUM 返回空行——**bench 只验行数不验值，静默掩盖**；zone 剪枝链路修通（七期）才暴露 | parse_zone_map_v5 加 dec_scale 参数（fixed/forbp 数据区前置 scale 帧内自描述，其余车道 None——DEC 列只会走这两条车道），读侧回填 zone scale；**改格式零改动** | 工作区 | dec128_zone_scale_roundtrip 回归测（内存 zone scale=2 → 落盘 → 读回 scale=2）+ storage 1283 全绿；SF=2 数据集已重物化（旧数据 zone 帧带错 scale 落盘）
| 15-🟢-18 | 🟢 | crates/pks-datafusion/src/lib.rs（set_zone_prune）+ benches/tpch_bench.rs（TPCH_VALUE_DIFF） | **bench 无值对拍**：Q6 误剪 SUM 值错误潜伏的直接教训——只验行数不验值，聚合恒 1 行掩盖一切 | 值对拍门禁：剪枝 on/off 双跑 × 22 查询，比对行数 + 全结果集 FNV-1a 字节指纹（列序敏感，可查出丢行/错值/乱序），diff 即 panic 拒出报告；进程内原子开关（新版 rustc env set/remove 是 unsafe） | 工作区 | **值对拍 22/22 全绿零 diff**（修复后剪枝正确性门禁锁死）；storage 1283 + df 592 全绿 |
| 15-🟢-19 | 🟢 | crates/pks-datafusion/src/pks_provider.rs（date_wide_window_no_false_pruning） | 反向断言补全：e2e 原只有"该剪的剪"（2030 窗口全剪），缺"**不该剪的不剪**"（大窗口零剪 + 值正确）——Q1 全剪疑点正是缺这半边才发现的 | 2400 行真实库 + 全域窗口（1999..2100）：断言 count=sum=2400 **且 skipped=0**；列名走 AS 别名（DF 聚合默认列名非 count/sum，首版取值落 -1 假阴性） | 工作区 | 1 测绿（值正确 + 零剪枝双断言） |

| 15-🟡-13 | 🟡 | crates/pks-storage/src/columnar_store/block/mod.rs（ColumnBlock::empty） | **跳列 Arc::new churn**：投影扫描每块 ~14 非投影列各分配一次空块（lineitem 1172 块 = 1.6 万次） | thread_local 复用共享空 Arc（clone 计数替代堆分配；空 Vec 不可变，仅强计数变化） | 工作区 | pax 713 / block 205 / zone_map 45 测试 |

| 15-🟠-11 | 🟠 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（unpack_forbp DEC128 臂） | **DEC128 双程搬运**：钱列全族（quantity/extendedprice/discount）每值 u128→16B 拷进 raw Vec→from_le_bytes 解回 i128，实测 DEC128-FORBP 5.4us/帧 vs I64 2.4us（用户问"哪个类型耗时最长"→车道数据定位） | DEC128 直产臂：`(9,16)` match 臂 + `forbp_unpack_into` cast i128，scale 由调用方消歧传入（legacy None→0 与透传语义一致）；**geomean 9.1→6.9ms（再 1.32x）**，Q6 decode 21.2→6.1ms（3.5x）、Q1 23.7→13.1ms | 工作区 | v5_forbp_dec128_wide_bitwidth_roundtrip（scale=2 往返断言）+ v5_ 16 测 |

| 15-🟠-10 | 🟠 | crates/pks-storage/src/pax_backend/utils/pax_io_read.rs（read_keys_from_slice） | **keys 逐 key 8 次字节装载 + 边界检查**：块级残差的 ~70%（两处调用方 pax_io_v5/pax_io_column 自动受益） | `chunks_exact(8)` 向量化（LVM 64 位装载）；**块级残差 106→46.9ms（-56%）**，decode 总和 429→379ms，PKS 单轮 235.3→217.9ms（PKS/DuckDB 1.32x） | 工作区 | v5_ 16 测 + TPCH 22✓ |

| 15-🟡-7 | 🟡 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（ENC_V5_VAR offsets 循环） | **VAR varint 循环跨 crate 调用**：每值 `pks_format::varint_u32_from_slice` + 逐次切片构造；字符串 offsets 差分绝大多数单字节（delta < 128） | 单字节快路径内联（b < 0x80 直取）；一次性预检 data_count 字节后循环内免边界检查；多字节仍走 pks_format 通用解码（语义逐字节一致） | 工作区 | v5_ 16 测（含 VAR zstd 契约 + 对拍） |
| 15-🟠-5 | 🟠 | crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs（unpack_forbp） | **FORBP 解码热点（S1b 正刀）**：逐车道计时实测 FORBP 占解码 CPU 90.3%（27.9us/帧 ≈ 27ns/值），原实现每值内层 while 按 1-8 位碎取（除法/取模/边界检查）+ u128 Vec→字节 Vec 双中转 | 快路径：bit_width ≤ 56 时（bit_off = bit_pos%8 恒 ≤7 → bit_off+bit_width ≤63 ≤64）每值一次 u64 小端读 + 右移 + 掩码，与逐位累积严格等价（同一 LSB-first 位流）；bit_width == 0 直填 base；> 56（DEC128 宽位）保留通用逐位路径 | 工作区 | v5_forbp_fastpath_boundary_roundtrip（bit_width 0/≤56/>56 三域+跨零+极值+尾部截断）/ v5_forbp_dec128_wide_bitwidth_roundtrip / pks-format 参考对拍 / v5_ 16 测 |

## 负结果封存（探针不过门，落账不翻案）

| 编号 | 定级 | 探针 | 数据 | 结论 |
|------|------|------|------|------|
| 15-⚫-1 | ⚫ | zone_map 聚集度探针（examples/zm_cluster_probe.rs，SF=2 全表） | TPC-H 过滤列块跨度 avg 99.8-100%：l_shipdate/o_orderdate/l_quantity/l_discount/p_size 模拟 10-90 分位范围谓词可剪 **0-10%** 块；仅主键/join 键（l_orderkey 0.1%、ps_partkey 0.6%）聚集——而主键剪枝已由 idx key_min/key_max 生效 | **lazy 路径 zone_map 谓词剪枝接线不做**：过滤列未聚集，剪枝率低于 20% 门。历史 A/B（archive/main_sf025_B_recluster.log，recluster by l_orderkey）同款混合结果（Q1 -24% 但 Q8 +107%）。触发复活条件 = 数据按过滤列聚集（写侧聚类策略）或 join 键动态过滤（plan39 S8/S13 线） |
| 15-⚫-2 | ⚫ | VAR zstd 默认值 A/B（PKS_VAR_ZSTD=0/1，SF=2，3 轮中位） | 关：geomean 15.9ms、I/O 58.9MB(Q1)；开：16.5ms、37.9MB。**关仅快 3.6%**（单轮无预热口径的 24% 系冷启动假象——单轮本身比同配置 3 轮中位慢 28-61%） | **默认维持开**：3.6% 暖缓存延迟换 33% 磁盘节省（SF=300 生产规模 ≈200GB 级），默认保守不改格式面；逃生门 `PKS_VAR_ZSTD=0` 落地（try_zstd_var 入口读，读侧按帧 flags 位分派不受影响）。CPU 受限部署可自行关 |

## 关键实测数据（本批产出，引用先核）

### 线程缩放探针（解码瓶颈判定）

RAYON_NUM_THREADS=1 vs 默认（SF=2，PKS 臂单轮）：

| Q | 1 线程墙钟 | 多线程墙钟 | 缩放 | 1 线程 decode CPU | decode/墙钟 |
|---|---|---|---|---|---|
| Q1 | 84.3ms | 25.9ms | 3.25x | 74.2ms | **88%** |
| Q6 | 48.6ms | 14.8ms | 3.28x | 45.1ms | **93%** |
| Q8 | 87.7ms | 27.4ms | 3.20x | 79.0ms | **90%** |
| Q21 | 156.3ms | 55.0ms | 2.84x | 136.0ms | 87% |

**结论：解码是瓶颈**（单线程下 decode CPU = 墙钟 88-93%），推翻 plan39 §S12"解码占 18%"（该口径系 DataFusion metrics 漏计存储层解码）。

### 逐车道解码成本（examples/decode_lane_probe.rs，PKS_BLOCK_CACHE_MB=0，SF=2）

| 车道 | 行占比 | bytes_out 占比 | 原始解码 | S1b 一期后 | S1b 二期后 |
|---|---|---|---|---|---|
| FORBP | 68% | 63%（7.54x 压缩） | 9240.4ms（90.3%，27.9us/帧） | 1495.6ms（59.9%，4.5us/帧） | **788.1ms（44.8%，2.4us/帧）** |
| VAR | 9% | 12% | 457.2ms（10.5us/帧） | 433.0ms（10.0us/帧，varint 快路径） | 435.6ms（10.1us/帧） |
| FSST | 30% | 20% | 341.5ms | 359.8ms | 351.3ms |
| DICT | 6.5% | 4.5% | 188.7ms | 201.5ms | 185.1ms |
| **合计** | — | — | **10227.8ms** | **2498.3ms（4.1x）** | **1760.1ms（5.8x）** |

FORBP 累计 **11.6x**（27.9 → 2.4us/帧）。VAR 的 varint 快路径只换来 5%（10.5→10.0us）——该车道大头是 zstd 解压（~3us/帧）而非 offsets 解析，二次优化应走"解压上下文复用"或接受 `PKS_VAR_ZSTD=0` 逃生门，不再投 varint。

### S1b 端到端收益（TPCH_SF=2，warmup + 3 轮中位）

| 口径 | 改前 | 改后 | 加速比 |
|---|---|---|---|
| 22 题 geomean | 16.5ms | **10.8ms** | **1.53x** |
| 22 题总和（单轮） | 552.3ms | **315.6ms** | **1.75x** |
| 相对 DuckDB（总和） | 3.30x | **1.89x** | — |
| 相对 DF 地板（总和） | 1.71x | **0.97x（反超）** | — |

22/22 查询全部提速（Q16 1.11x ~ Q15 1.97x）。**PKS 全链首次反超 DataFusion 裸地板**——存储层从税变赚。

## 对拍账本

`benches/reports/tpch_compare_sf2_20260921.md`（三臂：DuckDB 167.2ms / 地板 323.7ms / PKS 315.6ms，
geomean 5.97 / 8.24 / 11.88ms）。Q15 行数三臂不一致疑点（PKS=1/地板=1/DuckDB=0）登记不裁决，
倾向 DuckDB 臂 DOUBLE 近似失配，值级 diff 留独立立项。

## S1b 二期最终验证（2026-09-21 重启后干净窗口，CPU 1-6%）

| 层 | 证据 | 状态 |
|---|---|---|
| 正确性 | 16/16 v5 测试（含 2 个 FORBP 边界测试：bit_width 0/≤56/>56 三域 + 跨零 + 极值 + 尾部截断 + DEC128 宽位）+ pks-format 参考读侧对拍 + `cargo check --lib` 零错误 | ✅ |
| 车道级 | decode_lane_probe（68% 负载下重跑复现一致）：FORBP 4.8→**2.4us/帧**（2.0x）；全表 decode 2585→**1760ms**（1.47x） | ✅ |
| 端到端 | SF=2 3 轮中位：10.8ms（一期）→ **8.2ms（二期，再 1.32x）**；decode CPU 653.9→**413.6ms（-37%）**。累计 vs 原始 16.5ms = **2.01x** | ✅ 干净轮实测 |
| 三方对拍（三臂同干净窗口单轮） | DuckDB 164.5ms / 地板 139.5ms / PKS **235.3ms**；PKS/DuckDB **1.43x**（S1b 前同口径 3.30x）；PKS/地板 1.69x | ✅ |

### 污染战役实录（四次失败 → 重启成功，方法论沉淀）

用户中午起有一脚本死循环把 CPU 压在 100%；用户处理后降为波动，但 22:00 起同事跑
pks_datafusion 测试套件（间歇突发 32-100%）。四次复测 geomean 29.2 / 17.0 / 21.1 /
13.5ms（对照干净轮 8.2ms）——**三轮全污染时中位口径也救不回**（负载占空比 >50%），
11 轮中位（13.5ms）仍差 65%。最终用户重启机器，CPU 1-6% 窗口一次测得 8.2ms。

**两条教训**：
1. **内存门用错口径**：曾以"bench 编译需 8GB"为由推迟运行——实际基准二进制已编译，
   运行峰值 RSS 实测仅 657MB，free 23.6GB 时完全可跑。8GB 是**编译**口径，
   运行已编译二进制应按实测 RSS 核算（用户指出）。
2. **CPU 时间口径亦非完全抗污染**：污染轮 decode CPU 475-602ms vs 干净轮 413.6ms
   （虚高 15-45%，内存带宽/缓存争抢）——"CPU 时间抗污染"只在轻负载下成立，
   重污染下同样失真。且 bench 只输出中位不输出逐轮，逐轮最小值需另存日志。

### 撤回声明

本册早前"PKS 全链反超 DataFusion 裸地板（0.97x）"**结论撤回**：当时地板臂三题
（Q12=56.9 / Q16=51.8 / Q18=65.0ms）实测亦处污染窗口（干净值仅 5.6/3.6/18.4ms，
差 10-14 倍）。干净口径地板 139.5ms < PKS 235.3ms。对拍账本已同步更正。

## 第二轮税单与类型文档对账（2026-09-22）

### 新税单（车道快照埋点后，22 题 decode 429ms → 三连刀后 379ms）

| 组成 | 刀前 | 刀后 | 占比（刀后） |
|---|---|---|---|
| FORBP 列帧 | 269.1ms | ~265ms | 70%（S1b 后已是 2.4us/帧，见二期表） |
| 块级残差（keys+deleted+跳列） | 115.0ms | **46.9ms** | 12.4% |
| FSST 列帧 | 22.4ms | ~22ms | 5.8% |
| VAR 列帧 | 14.4ms | ~14ms | 3.7% |
| DICT 列帧 | 8.1ms | ~8ms | 2.1% |

### plan54 v3.0/v3.1 扩写对性能线的裁决（用户问"类型文档是否有帮助"）

| 文档项 | 对性能线 | 处置 |
|---|---|---|
| **D4 时间戳秒级→微秒** | **金子**：TS 过滤列在 9 题出现，Microsecond 口径转换更窄 + 正确性修复 | 等同事 WIP（arrow_conv）落地后补（3 行） |
| D7 双 PHYS 分裂 | 雷区标记：z16_to_cv 按 phys 反解 zone map，同列两套 PHYS 语义分叉——将来接 zone map 剪枝时先闭合 | 登记不修（batch-4 窗口） |
| §5.2 向量架构钉死 | 排刀用：f16/f8/盘上 IVF 不挡检索，从性能主线剔除 | plan46 §8 batch-3 窗口 |
| D9/D10（ColKind/DDL 入口） | 正交（写路径 vs 读路径）；S1b 二期直产车道已覆盖 D7 落地后的流量方向 | batch-4 对口 |
| D11② 四同义词 + INTERVAL | 零性能收益，语料线粮 | 归 BATCH-13/14 线 |

**结论（用户问"有必要增加其他类型吗"）**：没有——当前税全部来自已有类型解码成本；
每加热路径 match 臂是负的边际性能。类型增补按文档排期走（batch-4）。

### 第四期：DEC128 直产（2026-09-22，用户问题"哪个类型最耗时"驱动的定向刀）

用户问"哪个类型耗时比较长，能否为需要反复判断的类型一次判断"——车道数据回答：
**DEC128 是单值成本最高类型**（5.4us/帧 vs I64 2.4us，2.2x），原因非"判断多"（enc_tag
每列帧已只判一次）而是双程搬运。补直产臂后：

| 口径 | 三期后 | 四期后 |
|---|---|---|
| geomean | 9.1ms | **6.9ms** |
| Q6 decode（3×DEC128 列） | 21.2ms | **6.1ms** |
| Q1 decode | 23.7ms | 13.1ms |
| Q15 decode | 35.2ms | 13.8ms |

**总战果（BATCH-15 全期，2026-09-22 凌晨同窗口三臂收口）**：

| 口径 | 批前 | 批后 | 加速 |
|:---|---:|---:|---:|
| geomean（3 轮中位） | 16.5ms | **7.0ms** | **2.36x** |
| PKS 单轮总和 | 552.3ms | **209.1ms** | **2.64x** |
| decode CPU（bench 口径） | ~660ms（S1b 前推算） | **~170ms** | ~3.9x |
| decode CPU（探针全列口径） | 10228ms | 1760ms（二期实测，后续未再测） | 5.8x |
| PKS/DuckDB（同窗口单轮） | 3.30x | **1.43x** | — |
| PKS/地板 | 3.96x | **1.50x** | — |

22 题中 **8 题反超 DuckDB**（Q2 0.55x / Q10 0.75x / Q16 0.80x / Q22 0.84x / Q12 0.87x /
Q5/Q9 0.96x / Q19 1.00x 持平），Q2 甚至反超地板（0.95x）。SQL 类型语义零改动——
DEC128 仍是 Decimal128(p,s)，只是解码路径少两次搬运。

**六期（zone 剪枝修通，2026-09-22 晨）**：Q15 分析发现 zone 0/0 根因共**四层**——
①AND 合取树不展开；②bound_value 无 Date 臂；③scalar_to_json 不认 Date32（三层都在
provider 侧）；④**lazy 流列级 zone 剪枝缺失**（storage 侧：build_lazy_stream 只折主键
key_range，TPC-H 谓词列非主键 → hint 永远无人消费；此为真根因，前三层修完 bench 仍
0/0 才暴露）。四层全修：日期窗口谓词（Q15/Q3/Q12/Q20 共 4 题）全链贯通——
provider 产 hint → lazy 流按 hint 解块后判 zone → 交空跳块（计数器口径与 eager 齐）。
**e2e 行为级证明**：20000 行真实库 + 窗口查询断言 skipped>0（1.21s 绿）。
pks-resp WIP（structures.rs:543）同事 8:37 活跃编辑中、08:5x 自行修复——期间未代修
（活跃开发非弃坑翻车），哨兵检测到修复后已自动补跑一轮 bench（仍 0/0 = 正是第④层
暴露的过程证据）。**七/八期刀后墙钟与 zone skipped 量化：性能窗口开放后统一批量跑**
（用户拍板：代码层优先，性能验证殿后）。

**九期（DEC128 zone scale bug，2026-09-22 午后）——本批最重要发现，🔴 级正确性 bug**：

Q1 全剪疑点追查链（每步都有实证）：①边界单测证明 zone_overlaps_hint 判定函数无缺陷
（Q1 场景"应保留"断言过）；②首版探针报"zone 列错位一格"——**探针自身 schema 漏 5 列**
的假信号（教训：手搓 schema 对账必须先 diff 列数）；③正确 schema 重探：写侧 zone
正确（shipdate I64(8067,10186)）；④hint_trace 实测 Q1 hint high=10471 > 10186 →
**全部块应保留**，但实测全剪；⑤Q6 判定复现实验锁定：zone `Decimal128(100, **0**)`
vs hint `Decimal128(2400, **2**)` → rescale 后 10000 vs 2400 交空 → 剪——**scale
语义错位实锤**；⑥格式层对账：cv_to_16b 的 `Decimal128(v, _)` 丢弃 scale、
z16_to_cv 的 `9 => Decimal128(i128, 0)` 硬编码 0——16B 装不下 i128+scale 是**格式
设计缺口**，剪枝从未消费过 DEC zone 时无害，七期剪枝链路修通后第一次踩响。

修复：parse_zone_map_v5 回填帧内自描述 scale（DEC128 数据区前置 scale，fixed/forbp
车道）。Q1 修复后 0/1172（全保留，正确）；Q6 0/1172（zone 1.00..50.00 与 <24.0 交
非空，不剪正确——**修复前 256/256 全剪且 SUM 值错误**）。

**方法论沉淀**：①bench 只验行数不验值——聚合查询恒返 1 行会静默掩盖误剪，值对拍
（剪枝 on/off 双跑 diff）必须进 bench 例行；②手搓 schema 探针先 diff 列数再信结论；
③"性能优化暴露正确性 bug"是常态——剪枝快了 6.6 倍的那个查询（Q6 0.9ms）正是
剪错了的。

**十期（值对拍门禁，2026-09-22 午后）**：九期方法论①当轮落地——TPCH_VALUE_DIFF=1
双跑值对拍进 bench（22/22 零 diff 绿），"该剪的剪"+"不该剪的不剪"双向 e2e 齐备。
此后任何触碰剪枝/下推/扫描语义的改动，跑一次值对拍即可守住正确性底线。

机制：pks-datafusion 进程内 AtomicBool 开关（`storage::set_zone_prune`，provider scan
入口消费——关闭即 `hints.clear()`，行为等价剪枝不存在；不用 env：新版 rustc set_var
是 unsafe 且静态保证无并发翻转窗口）+ bench 侧 FNV-1a 全结果集指纹（逐 batch 逐列
按字节、列序敏感——丢行/错值/乱序皆可检出，聚合恒 1 行不再有静默掩体）。收口验证
（2026-09-22 晚，SF=2 单轮）：22/22 双臂（行数+指纹）全等零 diff；storage 1283 /
datafusion 592 全绿（含新增 `date_wide_window_no_false_pruning` 反向断言：100% 命中
窗口 count/sum=2400/2400 且 skipped==0——九期修复的"不该剪的不剪"回归锚）。
**已知弱校验面**：Q4/Q8/Q20 双臂同 0 行（同轮计时表"返回行数"亦 0）——on/off 一致性
成立但"双空相等"对这三题退化为恒真；三题 0 行与剪枝无关（Q4/Q20 zone 0 剪仍 0 行、
Q8 on/off 同值），疑查询语义问题，另行追查。

**十一期（SF=10 三方对拍 + 旧帧数据集值错误，2026-09-23 凌晨）——门禁首战抓真 bug**：

干净窗口三臂复测（CPU 0-1.6%、free 39.9GB 起跑）：地板 753.7ms / DuckDB 399.4ms
完成；**PKS 臂被值对拍门禁 panic 拦下——Q18 100 行（LIMIT 打满）vs 地板/DuckDB
58 行**。逐层归因（`examples/diag_q18_having.rs` 探针 P1-P6d）：SQL 语义层三通道
（router/ctx.sql/sql_dataframe 流式）手造数据全对洗清 → 分叉锁定 lazy 持久化库：
`l_quantity` 直读 3200/4500/3300（应 ∈[1,50]），**逐值 ×100**——DEC128 scale 错位
（九期同族），且 zone 0/0 与剪枝无关，是**数据帧读侧对旧帧解码错误**。根因：九期
修复只重物化了 SF=2；SF=0.01/SF=10 是 9/19 落盘的**修复前旧帧**（marker gen=2
永远命中），首晚值对拍跑在 SF=2 新帧上 22/22 绿，掩盖了旧帧仍坏。
连带缺陷：`DATASET_GEN_VERSION` 未随帧格式修复 bump——**指纹对"格式世代"失明**
（已修：v2→v3，"改磁盘帧格式=改生成逻辑，同 bump"入注释）。
处置：SF=0.01/SF=10 已重物化（SF=0.01 复验 P6d 32.00/45.00/33.00 ✓、SUM max 281 ✓；
SF=10 终验 22/22 值对拍绿、Q18 归正 58 行与外部臂对齐）；**旧帧读侧兼容未修**
（现有存量旧帧文件若不重物化仍读错值——读侧按帧内自描述 scale 解码的补丁另立）。
三臂终账（同 harness 同参，逐题见 benches/reports/tpch_{report,floor_report,
duckdb_report}.md 01:52/00:49/01:03 版）：**PKS 859.8ms（09-06 账 1930.7ms → 2.25x
提速）/ 地板 753.7 / DuckDB 399.4——对 DuckDB 4.42x→2.15x，适配层税 2.25x→1.14x**；
Q2（0.75x）/Q22（0.77x）已反超 DuckDB。

**十二期（Q7 形状税归因 + 语料修正 + dyn filter 裁决，2026-09-23 上午）**：

三形态对照实测（`examples/diag_q7_form.rs`，SF=10 新帧）：bench 现状 160.7ms
（12 行）→ 补规范日期谓词 131.8ms（8 行）→ 谓词 + OR→UNION ALL 114.8ms（4 行）。
①**bench Q7_SQL 缺规范 `l_shipdate BETWEEN '1995-01-01' AND '1996-12-31'`**
（多扫 4 年、绝对值虚高 ~30%、行数 12 vs 规范 4-8）——已补（外层括号保证
`(A OR B) AND C` 语义），三臂同常量自动同步，账本内一致；与 09-06 旧账 Q7
逐题不再可比（语料变了）。②OR→UNION ALL 改写实测只省 13%（DF 已把 OR 下推为
nation join filter，25→2 行提前过滤），通用 optimizer rule 需静态判互斥（判不了
即重复计数错值）——**不做**。③EXPLAIN ANALYZE 显示 Q7 剩余大头 = 200 万中间行
× 3 层 Partitioned HashJoin shuffle（每次 Repartition 100MB 级）。
④**dynamic filter 裁决**：DF55 `enable_join_dynamic_filter_pushdown`（default=true）
已从区间型（bounds）进化为 membership 型（小 build 侧 InList / 大 build 侧
HashTableLookup，`shared_bounds.rs create_membership_predicate`）；plan39 S8 当年
负优化（Q18 174→205ms）实测的是旧区间型——对连续键值域裁 0 行纯付 evaluate 税。
PKS 侧接收协议 `PksScanExec::handle_child_pushdown_result` 已实现，
`PKS_DYN_FILTER=1` 即开。**A/B 实测裁决（2026-09-23 10:33/10:48 干净窗口两轮，
值对拍门全开 22/22 绿）**：membership 型 dyn filter 对 Q7 **无收益**——Q7 关
51.3/48.6/51.2ms vs 开 53.5/64.8/52.3ms（轮次噪差内，无正向分离），Q18 开臂
反慢 ~15%（67-81→83-93ms，每批 evaluate 税重现）。原因：supplier⋈lineitem 的
build 侧全 1 万 suppkey（近乎全域），membership 裁不动；decode 占 Q7 的 ~90%
（48.8/53.5ms），扫描侧行裁省不掉解码列帧成本。**裁决：维持默认关，此线关闭**
——dyn filter 对"小 build 侧 + 行处理主导"负载才有意义，TPC-H 形状不吃。
Q7 语料修正本身兑现 **112.1→53.5ms（2.1x，3 轮中位 53.5，单轮 48.6-64.8）**，
与三形态探针预测（~50ms 量级）吻合。

**十三期（投影感知块缓存，2026-09-23 午后）——cache_hits 恒 0 根治**：

车道解码账本（`v5_lane_decode_dump` 新增 us/帧列，接进 bench 报告）裁决解码侧
单帧成本已到地板：FORBP 0.99us/帧（147 万帧占 69.9%）、FSST 3.57、DICT 3.94、
VAR 20.01（仅 8.9K 帧占 8.5% 不值得动）——"单帧再优化"路线关闭，剩余 FORBP
税的形状是**帧数**不是帧成本。随即抓到真问题：**22 题 cache命中 恒 0/N**——
`BlockCache` 查/存被 `projected.is_none()` 门槛拦住（全列读才缓存），而 DF 扫描
永远带投影 → 同表同投影反复扫全部裸解码（值对拍双跑尤甚，147 万帧 ≥3 份冗余）。
修复：缓存键 `usize` → `(usize, u64)`（块号 + 投影列集 FNV 指纹，None=u64::MAX
占位），`read_block_projected` 投影路径接入 get/put；投影读出的 PaxBlock 列集
即投影子集，绑定指纹复用安全（pax_lazy.rs:283/306 两点 + BlockCache 三处签名）。
**验证（SF=10 值对拍门 22/22 绿 + warmup+3 轮）**：Q2/Q11/Q13/Q16 命中率 100%
（第二遍 decode 0.0ms、I/O 0MB）、Q9 71%、Q18/Q21 部分；22 题合计 **955→843.6ms
（-12%）**，对 DuckDB 2.39x→**2.11x**、对地板 1.12x。storage 1283/1283 零回归。
**已知边界**：lineitem 多投影变体总和（每投影独立条目）超 2GB 默认预算时 LRU
互踢（Q1/Q6/Q19 含 l_comment FSST 大帧仍 miss）——`PKS_BLOCK_CACHE_MB` 调大
可吃进，属部署参数；大预算实验另测。
**大预算实验（6GB，干净窗口复测，首跑撞同事编译作废）**：22 题 927.1ms——
**比 2GB 的 843.6ms 反慢 10%**，且 Q1/Q6/Q19 依旧 0 命中。**修正归因（首判
"列序指纹"被实测否决——fields 投影序同 SQL 确定性，排序救不了）**：三题
miss 是真驻留超预算——Q1 投影 8 列，块解压驻留估算 8192 行 × 8 列 × 16B ≈
1MB/块 × 5860 块 ≈ **5.8GB 单投影即超 6GB**（还与其它题投影竞争），LRU 自踢。
②大预算反慢 10% = moka 大容量 LRU 维护开销 + weigher u32 饱和边界反噬。
**裁决：默认 2GB 不动；宽投影查询的缓存命中要靠"帧级缓存"（存压缩帧
~193MB/表而非解压块）才治本——架构改动，另立刀目不阻塞本期。**

**十四期（帧级缓存 + DSQP 原生查询线，2026-09-23 白天窗口）——刀②落地 + 首份双线证据**：

刀②帧缓存（frame_cache.rs，(块号,列号)→解码列帧 Arc，`PKS_FRAME_CACHE_MB`
默认 1024）+ DSQP PaxQuery 原生查询（executor/pax_query.rs，operation
"pax_query"，谓词/聚合直打 ChunkColumn，零 Arrow/零 DF，dispatch 单点路由）。
**修源码五件（全部真实撞出，非预设）**：①`feed` 只吃 Num——Decimal 聚合列
（lineitem 金额/数量主形态）全喂不进累加器（sum=0/avg=NULL）；②`cmp_ord`
缺 Dec-vs-Num 臂——JSON 数值谓词界对 Decimal 列恒不命中；③`group_key` 的
Dec 落 `_` 臂——不同金额塌同组；④**lazy 库 scan_columns 静默返回空**（Vec 版
覆写只读 eager 驻留块，lazy_sources mmap 流无人读——SF=10 数据集四题全 0 行
实锤；切 `scan_columns_iter`（lazy→流式 + eager/bitcask→trait 默认兜底））；
⑤merge_chunks 缺 Shared 骨架臂（lazy 流首 chunk 天然 Shared，`SharedI64+SharedI64`
落 `_` 报 variant mismatch——补 I64/F64/VarStr/Decimal128 的 Shared 骨架/来源
全组合，产物归一 owned）。回归：pax_query 模块 8/8（+3 Decimal 锚），
executor 全量 991/991。
**SQL 线复测（SF=10，warmup1+3 轮，值对拍门 22/22 ✅）**：三轮
839.7/852.8/849.5，中位 **849.6ms**（对 01:52 基线 859.8 仅 -1.2%）；Q1/Q6
block cache 仍 0/5860。**8GB 帧缓存复测**：22 题每题中位合计 **805.3ms
（-5.2%）**，改善来自窄投影题重扫；Q1/Q6/Q19 宽投影依旧 miss——**与十三期
"真驻留超预算"结论一致：帧缓存治窄投影重扫，治不了宽投影首次扫描**。
预期 ~700ms 未达成，差口 = 宽投影 4×DEC128 列 ~3GB/投影 + FSST 大帧，超
默认 1GB 帧预算（部署参数，非代码缺陷）。
**DSQP 原生基线（SF=10，examples/dsqp_pax_baseline.rs，首轮）**：
Q1(形态，6 聚合+双列 GROUP BY) **1224.7ms** / Q6(全语义) **414.1ms** /
Q12(单臂残形) 263.8ms / Q14(单表残形) 259.2ms；帧缓存命中 73%
（126,282/173,162），解码全程仅 210.5ms。**值可对拍**：Q1 count_order=
3,733,296、sum_base_price=188,401,118,946.03 与 SQL 线同量级同值。
**结论（重要）：DSQP 原生线比 SQL+DF 线慢 22-44 倍（Q6 414 vs 18.8、
Q1 1224.7 vs 27.9）——瓶颈不在存储解码（210ms/全程），而在执行器出口：
谓词逐值 get_compact 枚举装箱 + 投影分支逐行 HashMap<String,Value> JSON
物化。600 万行扫全表时出口行式化完全主导。"存储原生执行 vs 引擎+适配层"
的首份直接证据：**适配层不是税，向量化流水线才是 SQL 线快的根源**；DSQP
原生线要追平必须向量化谓词 + 列式聚合出口（下期刀目）**。
过程注记：examples 显式 [[example]] 注册制（Cargo.toml），新 example 必须登记
否则 `no example target named`；example 侧 PaxQuery 过 authorize 闸门须
super_admin scope 包裹（PROBE authorize 匿名拦截实测）。

**十五期（DSQP 执行出口去装箱，2026-09-24）——四题 -32%~-50%**：

十四期定位瓶颈在执行器出口（装箱 + 逐行 position 字符串扫描 + 逐行键分配），
本刀三处向量化：①typed 直读视图层（NumColView/StrColView/GroupColView——
chunk 列一次 match 借成静态切片，值零装箱、字符串 &str 零分配；Compact 载体
保留装箱 Fallback，行为等价）；②谓词 fast path（数值/字符串 typed 载体切片
循环；**Dec 列走 i128 精确比较**与装箱路径 (Dec,Num) 臂逐字同构，防大额
decimal 浮化失序；NULL 一律不放行含 $ne，三值逻辑与原路径严格一致）；
③聚合主循环下标预解析（原每行每聚合列 field_names.position() 字符串扫描
——Q1 5 聚合 × 580 万行 = 2900 万次）+ GROUP BY 键视图直读 + 键缓冲复用
（原每行 Vec 新分配）。`feed`/`group_key` 装箱路径保留 `#[allow(dead_code)]`
为对拍参照。
**等价性**：新增 `typed_fastpath_parity_with_boxed_path` 对拍锚
（parity_check：谓词掩码/累加器终态/组键三对全行全列逐值比对，含 NULL
掩码与 Dec 列）+ 既有 9 测；executor 全量 992/992。
**战果（SF=10 四题中位，十四期 → 十五期）**：Q1 1224.7→**664.6ms（-46%）**
/ Q6 414.1→**206.4ms（-50%）** / Q12 263.8→**140.8ms（-47%）** / Q14
259.2→**176.3ms（-32%）**。值核验：Q6/Q12/Q14 与十四期逐位相同；Q1 首行
组不同（HashMap 迭代序），两组 count 和 = 6,000,000 恰为全表行数。解码
账本不变（204.3ms），差值全部来自执行器出口。对 SQL 线差距收敛至 Q6
206.4 vs 19.4ms（10.6×，十四期 21×）。
**剩余瓶颈（下期刀序）**：①merge_chunks 全量 owned 物化（Q6 只需 4 列 ×
600 万行却拷贝全部投影列；应 per-chunk 流式聚合免合并）；②逐行 HashMap
entry 查找（可先按 chunk 预分组）；③投影分支仍逐行 JSON 物化（带 LIMIT
的点查场景不痛，全表导出场景痛）。
附带：pax_io_v5.rs 十四期遗留的 frame_cached 函数体单行粘连（3 行 945/2173/815
字符）rustfmt 修复为 113 行规范格式（抽取→格式化→拼回，全文件无其余改动；
v5 测试 17/17 绿零行为变化）。

**十六期（免合并流式执行，2026-09-24）——四题再 -10%~-25%，累计 -39%~-60%**：

十五期刀序第①项落地：`execute_pax_query` 重构为 **per-chunk 流水**——
删除 `merge_chunks` 全量 owned 物化（原路径 Q6 4 列 × 600 万行投影列全量
拷贝一遍；内存界从"全表 + 合并副本"降为"单 chunk + 组表"）。每 chunk
独立建 typed 视图、求 live 掩码、喂聚合/投影（下标按名字解析在 chunk 循环
内、行循环外）；聚合组表跨 chunk 共享，分组显示值首次遇见时物化一次。
投影分支同步流式化：offset/limit 状态跨 chunk 累积，**LIMIT 命中即 break
——scan_columns_iter 惰性使后续 chunk 不再解压**（点查场景收益，Q6 类
全表谓词聚合不受此影响）。死码清除：`merge_chunks`/`append_column`
（280 行，随流式化失去全部调用者）、`NumVal`/`at_raw`/`I64ColView`
（十五期残留未用）。
**等价性**：模块 9/9（含 parity 对拍锚）+ executor 全量 992/992；
SF=10 值核验四题与十五期**逐位相同**（Q1 首行本轮恰好同组，
count_order/sum_base_price 等 6 值逐位对上）。
**战果（SF=10 中位，十四期→十五期→十六期）**：Q1 1224.7→664.6→**605.1ms**
（累计 **-51%**）/ Q6 414.1→206.4→**180.0ms（-57%）** / Q12 263.8→140.8→
**106.6ms（-60%）** / Q14 259.2→176.3→**158.8ms（-39%）**。对 SQL 线差距：
Q12 收敛至 2.8×、Q14 7.0×、Q6 9.3×（十四期 21×）、Q1 21×（残形不含
表达式聚合，非同语义可比）。解码账本恒定（202.6ms），两期提速全部来自
执行器出口。
**剩余瓶颈（下期刀序）**：①谓词求值仍逐行逐列（可位掩码化/分块批求值）；
②投影出口逐行 HashMap JSON 物化（Q14 类全表残形的主导项，流式 JSON
写出或 Arrow 载荷可再砍）；③`group_vals` 显示值仍走 get_compact 装箱
（每组仅一次，非热点）；④SQL 线同题（Q6 19.4ms）胜在向量化过滤 + 列式
聚合物理算子，DSQP 路径追平需列式谓词求值 + 零 JSON 出口，属架构刀。

**十七期（位掩码 + 零分配组键 + 全局聚合快路径，2026-09-24）——第一档收官刀**：

三件：①live 掩码 `Vec<bool>` → **u64 位字**（LiveBits，6M 行 6MB→750KB
驻 L2；纯 count(*) 走 popcount 免行遍历）；②**零分配组键**——原路径
`std::mem::take(key_buf)` 每行一次堆分配（Q1 580 万次 malloc）改为
get_mut 借查优先、仅新组 clone；③**全局聚合快路径**——无分组列时本地
累加器（原路径每行一次空键 HashMap entry 查找；Q6/Q14 形态），收尾产
单行不再过空键 HashMap 兜底。
**翻车与翻案（本轮最重要教训）**：首版把十六期既有的"已死行短路"
（`if !live[i] continue`）在位掩码化时误删——Q6 180→248.8ms（+38%）、
Q12 106.6→149.0（+40%）：多列谓词时第二、三列全量重扫已死行（Q6 第一
列选择性过滤后仅剩 ~30% 活行，短路才是选择性谓词的主收益来源）。恢复
短路后四题全部回落并刷新。**位掩码本身的收益小于短路，两者必须共存**。
**等价性**：模块 13/13（+4 十七期锚：全局聚合快路径五函数/count(*)
popcount/空集 SQL 语义/零分配组键行为不变）+ executor 全量 **996/996**；
SF=10 值核验四题与十六期逐位相同。
**战果（SF=10 中位，十六期→十七期）**：Q1 605.1→**578.8ms（累计 -53%）**
/ Q6 180.0→**164.9ms（累计 -60%）** / Q12 106.6→**128.7ms（-51%，本期
+21% 回归后仍净优）** / Q14 158.8→**144.8ms（累计 -44%）**。Q12 本期
反升 = 谓词只有 2 列且选择性弱（shipmode MAIL 占 1/7 + 日期窗 1/7），
短路收益小而位掩码遍历成本相对高——形态依赖，登记不修（下期若做分块
批求值一并解决）。对 SQL 线：Q6 8.5× / Q12 3.3× / Q14 6.4×。
**第一档收官裁决**：十七期后剩余差距的结构 = 解码 ~50ms/题（物理地板）
+ 逐行解释执行残余。再往下需第二档架构刀（列式谓词批求值 + Arrow 出口），
收益/风险比明显变差——**第一档到此收官，第二档立项进 plan 再动**。

**十八期（DSQP hints 下推 + 两存储层真 bug，2026-09-24）——"点查是否更快"实测定案**：

用户之问：DSQP 免解析/免计划/免 Arrow 转换，点查该比 SQL 快？实测答案
**是——P1 主键等值 0.051ms vs SQL 0.62ms（12× 快）**，P3 等值限行 0.080ms
vs 0.342ms（4.3× 快）。分析型 3.3~8.5× 慢 + 点查 4~12× 快 = DSQP 双面定位
（点查/协议自洽主场，分析型让 SQL 线）——与最初"主打协议"设计吻合。
本刀三件：①`compile_range_hints`（谓词→RangeHint 下推，DSQP 线此前空
hints 吃不到 zone 剪枝；Eq 双向封口/同侧取紧/小数与 $ne 保守不下推）；
②**修复 LazyChunkStream 空批次提前终止**（首批 8 块全剪 → stash 空 →
`next_chunk` 返回 None → 消费方视为流终止，**后续命中块永不产出**——
SF=10 l_pk∈[12340,12350] 首批 0-7 块全剪、命中块 12 → 0 行。存储层公共
bug，所有带 key_range hint 的流式消费者都踩；改为循环领批直到产出/耗尽）；
③**修复 delta 尾块 key_range 行过滤缺失**（r22 既有测试锚住该契约，长期
被 bug②掩盖——空批断流使窗外尾行从未走到消费方；next_tail 补行过滤，
I64/SharedI64 列 gather + 其他变体 Compact 重组）。另修 executor 十八期
前置：谓词/聚合列补进 scan 投影（lazy 裁列后谓词列缺席 → eval_live_mask
静默放行全表，count=600 万实测坐实；十四期潜伏 bug，eager 全列扫掩盖）。
**归因方法论**：三次假设三次翻案（缓存污染→排除、zone 判定→手工对拍
全 true、hint 值→插桩实值正确），最终靠"只打了 8 条 prune 日志"实锤
next_chunk 单批语义——**静态推理 12 步不如一处定向插桩**。两个探针期望值
错误（suppkey 值域/shipdate 窗外）由 SQL 裁判对平，非 bug。
**回归**：storage 1283/1283（含 r22 契约复活）、executor 999/999 + 模块
16/16、SF=10 四题值逐位不变且全线小刷新（Q1 563.3/Q6 155.4/Q12 100.7/
Q14 136.7ms——修复让分析型也吃到 zone 红利）。

**十九期（DSQP 执行器 chunk 级并行，2026-09-24）——四题 2.7~5.6×，DSQP
分析型反超 DuckDB 推算线**：

上帝视角审查前置：①DSQP 执行串行属实（pax_query.rs 顺序 for）而解块
已并行（LazyChunkStream PARALLEL_BATCH into_par_iter）——并行收益预估
修正为 3~5×（解块分摊 8 核）；②"Arrow 出口已有"过于乐观：encode_data_arrow
入口仍是 Vec<HashMap> 逐行（arrow_util.rs for row in data），Arrow 只是
最后包装——直拼出口需动 DsqpResponse 载荷结构（协议级，独立刀不做顺手）。
本刀：聚合分支 chunk 间 rayon 并行——chunks collect（等待=并行解码水合）
→ par_iter 逐 chunk 谓词+局部聚合（PartialAgg：全局累加器 / 局部组表，
chunk_partial_agg 为十七期语义逐字搬移）→ AccState::merge_from 交换律
归并（sum/count/min/max；**浮点 sum 结合序与串行差末位 ULP——与 SQL 线
DataFusion 并行聚合同口径**，Q1 sum_base_price ...85.0201 vs 串行 ...85.3583
为该差异，count/极值/整数逐位一致）。投影分支保持流式串行：LIMIT 早停
依赖 chunk 顺序，且点查是 DSQP 主场（P1 12×）不动。
**战果（SF=10 中位，十八期→十九期）**：Q1 563.3→**100.1ms（5.6×）** /
Q6 155.4→**47.6ms（3.3×）** / Q12 100.7→**36.9ms（2.7×，追平 SQL 线
38.5ms）** / Q14 136.7→**36.7ms（3.7×）**。对 SQL 线：Q1 3.5×、Q6 2.5×、
Q12 **1.0×**、Q14 1.6×——十四期开局的 21~43× 全谱系收敛到 1.0~3.5×。
点查复验零回归（P1 0.053ms / P3 0.091ms，投影分支未动）。
**回归**：executor 全量 999/999 + 模块 16/16（全局/分组/popcount/空集
语义锚全过——chunk_partial_agg 为逐字搬移，多 chunk 归并由 SF=10 5860
chunk 四题值对拍实测覆盖）。
**剩余空间裁决**：存储贴地（1.07~1.14× 地板）、引擎层 1.89× 属 DataFusion
固有（地板/DuckDB）、DSQP 线已借自有架构资产（零拷贝+并行解码+免解析）
在协议内形成全谱系竞争力。刀序遗留：Arrow 直拼出口（协议级）、FORBP
SIMD 位解包（20~30%）。

**二十期（聚类落盘 + bloom 点查剪枝，2026-09-24）——DSQP 线大赢、SQL 线
净输 3.4%、混合裁决：聚类不进默认路径，留作 workload 感知能力**：

上帝视角证据：55.1.0 基准 22 题报告里主力查询 zone 剪枝全零（Q1/Q6/Q12/
Q14 0/5860，Q8 1660/1662 证明机制本身好）——数据生成器逐行随机化使块级
min/max 等于全域，剪枝无物可剪。本刀：①bench 侧 TPCH_CLUSTER=1 聚类
物化（gen_lineitem_stream 全量行按 l_shipdate 稳定排序后落盘，桶名 10c
与随机桶互不覆盖，行内容/pk/行数零变化仅行序变）；②**bloom 生产接线**
（idx v3 bloom 早已写入盘上但生产点读路径从未消费——仅测试在用，真 bug
级沉睡资产）：LazyChunkStream 增 bloom_key（单点 key_range 构造期判定），
fill_batch_stash 块级 bloom_may_contain 剪枝（pax_lazy.rs 新增
bloom_available/bloom_may_contain，无假阴性、v1 缺位恒放行降级）。
**DSQP 线（10c vs 10）**：Q6 47.6→27.1（1.8×）/Q12 36.9→17.4（2.1×）/
Q14 36.7→29.3/Q1 100.1→92.2，谓词值逐位一致（revenue 12726918771.29 /
count 315340 / n 2000570）；P2 日期窗 56.2→7.0ms（8×）。**聚类代价**
：l_pk 物理乱序使 key_range 区间剪枝失效，P1 点查 0.05→9.97ms（200×）
——bloom 接线后 1.47ms（恢复 6.8×，SQL 线同享 1.93→0.85ms）。**SQL 线
22 题（10c vs 10，三轮中位+warmup）**：825.6 vs 798.7ms（**净输 3.4%**）
——日期窗族大赢（Q12 37.7→23.4 / Q15 33.1→25.3 / Q20 30.4→24.9 / Q14
21.8→17.6，zone 4937/5860=84% 剪枝率），join 族大输（Q18 77→119.9 /
Q21 99.9→133.4）："随机桶"实为生成器天然 l_orderkey 有序，按 shipdate
聚类摧毁 join 键局部性——VAR 车道解码 31.1→46.9ms（+51%）、I/O 变胖。
Q6 零剪枝（0/5860）非 bug：谓词全在 quantity/discount/price（无日期列）
，聚类键无剪枝力，正确行为。
**裁决**：①聚类不翻默认（SQL 线整体净负）；②DSQP 分析/日期窗负载有
2× 级收益——workload 感知选路（按聚类键选择数据布局）立为产品能力
方向，flush 路径 cluster_by 落地需用户拍板（EntityDef 已有 cluster_by
字段占位）；③bloom 接线无条件保留（聚类无关，随机桶点查零成本启用）
。**回归**：storage 1283/1283 全绿；DSQP 探针 P1/P3 值正确。
**plan44 对账**（用户指令"根据这几个和以前的继续优化"）：W4 字符串谓词
下推核查——字符串范围下推已被七期修复（build_range_hints Str 臂产
NumericOrStr::Str 界 + zone_map.rs Str×Str 字典序判交），同列多 filter
的 hint 合并（tighten_low/high）也已支持；唯一缺口 LIKE 前缀推导，受益
面仅 Q16/Q20（<5ms/798.7ms）不过 plan44 §5 自设 2x 门——**封存落账**。
W1 免解压统计目录维持"默认关"（W0 实测净负裁决不翻）；W2/W3 上游线
（OR join 形状 / 完美哈希聚合）维持挂起等 DF 窗口；W5-FSST 维持延后。

**二十一期（DSQP 向量化谓词，2026-09-24）——单算子 I64 wordwise 落地，
Q1 -6%、Q6/Q12/Q14 持平，收益量级诚实记小**：

设计：eval_live_mask 拆两层——I64 typed 列 + **单算子 + Num 界**形态走
eval_i64_wordwise（每 64 行一个 u64 keep 字批量合成，整字已死短路 +
nulls 一趟判零快路径）；其余全部形态（双算子/Dec/Str/F64/Fallback）保
持十五期逐行路径。**教训锚点（首轮翻车）**：初版把双算子也塞进
wordwise（per-row is_none_or 二次判定），Q6 实测 +21%——双算子在逐行
路径一次列遍历内联完成本就更优，wordwise 只赢在"每行 1 次位写 + 死字
短路"的单算子形态。收紧后复测（三轮）：Q1 94.3（-6% vs 十九期 100.1）/
Q6 46.3（持平 47.6）/Q12 36.7（持平 36.9）/Q14 37.1（持平 36.7），
值逐位一致（revenue=12726918771.29 / count=315340 / n=2000570 /
sum=100952121309.5995）。**判读**：谓词求值在 DSQP 四题墙钟占比已低
（chunk 并行后主成本在解码+聚合），本刀收益 0~6% 量级——"向量化谓词
2× 改善"的预期不成立，Q1 与 SQL 线 28.2ms 的差距主因在聚合分组器而非
谓词。**回归**：executor 999/999 + 模块 16/16。下一刀裁决：DSQP 分组
聚合的码上快路径（低 NDV 组键字典化，DuckDB 板斧①的我们层版——Q1 的
3.5× 差距所在）优先级升到 Arrow 直拼出口之前。

**二十二期（DSQP 分组码上聚合，2026-09-24）——负结果封存：DuckDB 板斧①
在我们形态下不过门，Q1 主税重定位到聚合器分发**：

设计（两轮）：①单列低基数码化（key_at u64 完美键→码表→Vec 槽位直积）
——Q1 双列组键（returnflag+linestatus）不命中，白实现；②扩展多列码化
（每列独立码 ≤65536 → 16 位拼包组合码 → 槽位直积，组数上限 64K 超限
回退）——Q1 实测 95.0~99.1ms vs 二十一期基线 91.6~94.3（**净负**）。
**归因**（这轮的真收获）：Q1 形态仅 6 组，组键 HashMap 查找本近似 O(1)
小表，逐行 Vec 键哈希从来不是主税；DuckDB 板斧①的收益前提是"逐行字符串
组键哈希贵"（其 compressed_materialization 压的是字符串键），我们十七期
已用 key_at u64 键把该税消掉了。**Q1 真实主税 = feed_row 逐行聚合分发**
（pax_query.rs:877：每活行 × 6 聚合 × match 分发 + AccState 更新，
373 万活行 × 6 = 2240 万次分发）。码化两趟扫描（首遍码化 + 次遍拼包）
比一趟 HashMap 反而多付。**处置**：码化路径整体移除（负收益不留门），
代码处留二十二期封存注释锚；四题回基线档（92.0/91.6 复测）。**下一形态
登记**：聚合器特化——按 spec 把 feed_row 的逐行 match 分发解开成
列级特化循环（sum 列只累加、count 列只计数，6 聚合 × 373 万行分发
→ 6 个独立紧循环），预期才是 Q1 对 SQL 线 3.3× 差距的正解。
**回归**：executor 999/999 + 模块 16/16；值逐位一致。

**二十三期（DSQP 聚合器特化，2026-09-24）——持平判读：分发税被高估，
Q1 对 SQL 线的剩余差距定界在解码+行循环本身**：

设计：compile_spec_agg_cols 预编译（全部聚合 ∈ {count,sum,avg} 且 typed
数值视图 → SpecAggCol 数组），行循环 feed_row_spec 内联 (count++, sum+=,
min/max 更新)，消 function 枚举 match 与 feed_at Option 分发；min/max/
count_distinct/Fallback 回退 feed_row 通用路径。**首次测出 3~7× 全面劣化
+ 剧烈波动——环境污染（同事 5 rustc ~16GB + QQLive，free 1.4GB），全部
作废**；等窗口（20 分钟轮询）后干净复测三轮：Q1 91.3/95.0/92.1 vs
基线 91.6~94.3（**持平**），Q6/Q12/Q14 同持平，值逐位一致，executor
999/999。**判读**：release 下 LLVM 已把 feed_row 的枚举 match/Option 分支
预测优化到位（6 聚合小枚举在分支预测器里近似免费），二十二期的"2240 万
次分发是主税"归因**被实测证伪**——分发税真实占比 ≪ 预估。特化路径保留
（语义等价 + 不劣化 + 对未来更复杂聚合形态留扩展点），但 Q1 剩余差距
（92 vs SQL 线 28.2ms）定界收窄到：**解码链（车道解码 46.9% share）+
行循环访存模式本身**——即 plan39 已定案的"扫描解码链 2.2× 族"在 DSQP
线的同款体现，属于刀② Arrow 直拼出口 / FSST/S1b 跟随池的领地，分组
器与聚合器两条 DSQP 内部路径已双双排除。**教训锚**：①release 优化下的
"分发税"直觉不可信，必须 A/B 实测（本册连续两期同教训）；②SF=10 四题
探针对环境极敏感（free<10GB 即污染），测前必须过双确认门。

**二十四期（Q13 税点考古 + 出口攒批刀，2026-09-24）——正负两面部：
定向 3.2× 大赢 / 全量净输 14.6%，环境变量开门保收益面**：

侦察链（q13_explain 探针）：Q13 3.02× 超地板（37.7 vs 12.5ms）税点
= FilterExec `o_comment NOT LIKE '%special%requests%'` elapsed 237ms/
32 分区（selectivity 100%——dbgen 无该子串，纯税）；join shape 健康
（probe_hit 100%）。账闭合：37.7-12.5=25.2ms ≈ Filter 折墙钟差。地板
对照（q13_floor_filter）：同谓词同数据 59.6ms/8 分区——4× kernel 税差。
判别（q13_like_kernel 三形态）：validity bitmap 无关（52.3 vs 52.1ms），
**批大小 2×**（8192 批 52.3ms vs 65K 批 26.6ms——like kernel 逐批
matcher 构建固定成本）+ 分区并发重建 matcher 的剩余 ~2×。
**刀**：PksScanExec Streaming unfold 出口攒批（状态三元组：chunk 暂存
+ batch 暂存 + 行计数，够 PKS_BATCH_ROWS 出一批，流尽冲刷；concat 在
Arrow 层 concat_batches——plan38 S6 chunk 层 Shared→owned 拼接税不
复发）。**定向收益**：Q13 37.7→11.3~12.8ms（3.2×，追平地板 12.5），
Filter 237→26ms（9×），批 188→26；Q18 114.9→95.6（-17%）。
**全量 A/B 判决（22 题）**：净输 14.6%（798.7→915ms，geomean 27.0→
30.8）——Q13 -66%/Q18 -17%/Q16 -6% 之外 **17 题变慢**（Q12 +86%/
Q15 +58%/Q14 +37%/Q2 +35%…）：高选择性剪枝/直出型查询的 concat
拷贝税盖过批开销节省——攒批把"剪剩的小结果"拼大批纯属白拷。
**处置**：默认回 0（关），PKS_BATCH_ROWS 环境变量开门定向启用（字符
串谓词扫描型负载）；自适应选路（按谓词形态/选择性）登记为后续方向，
需真实 workload 数据再裁。**回归**：pks-datafusion 492/492 两轮（开/
关都绿）；22✓ 值级不变。**探针资产**：q13_explain / q13_floor_filter /
q13_like_kernel 三 example 入册（计划考古/地板对照/kernel 判别三件套
模式，后续税点考古可复用）。注：回退默认关后的基线复测（881/999ms 两
轮）落在 QQLive+chrome 干扰窗口（free 0GB 档），数值作废——代码路径
回退的确定性由 492 测 + batch_target=0 直通旧路径逻辑保证，干净窗口
的基线重测留待补。

**二十五期（自适应攒批：Like 感知选路，2026-09-24 夜）——链路打通，
Q13 37.7→12.9ms（2.9×）默认生效；附带二十四期归因修正**：

链路：supports_filters_pushdown 对 Like/SimilarTo 从 Unsupported 改声明
**Inexact**（DF push_down_filter.rs:1154 实锤：Unsupported 谓词被直接丢弃
不进 TableScan.filters——诊断 probe 86 次 scan 构造 has_like=0 命中）→
Like 进 scan.filters → provider scan() 构造点 any_like 判定（AND 合取
剥层，深 16 防）→ with_batch_target(65536) → PksScanExec unfold 出口
攒批（二十四期机制）。语义零风险：我们不应用 Like（六算子外无 RangeHint
无谓词），FilterExec 保留兜底，Inexact = "可能应用"。
**实测**：探针三轮 Q13 12.8/13.3/13.7（Filter 23.9ms/25 批），bench
Q13 13.1/12.9（达标）；pks-datafusion 492/492 两轮。**判读补充**：
①上一轮 bench Q13=41 的"未命中"假象是 PKS_DEBUG_LIKE 探针自己的
filters.to_string() 开销（86 次 × 每查询格式化）——诊断代码污染被
当场识破；②晚间 Q12 41~46/Q15 34~38 vs 下午基线 23.4/25.3——二连跑
分账 Q12 decode 39.7ms 占 total 46.5 的 86%（cache 0/5860 冷启动 +
晚间盘速），且攒批开/关两臂同慢——**二十四期"Q12 +86% 是攒批 concat
税"的归因需修正为"晚间 decode I/O 污染为主因"**，攒批真实代码税
待明晨干净窗口重测定案（当前 22 题 891.7/29.9 是混合值）。诊断开关
（eprintln 块）已移除入库。

**二十六期（DSQP Arrow 直拼出口，2026-09-25）——落地保留，判读修正：
出口税是伪靶，DSQP 协议本身就不是大出口协议**：

实现：pax_query_arrow.rs 薄转换器（chunk×活行→RecordBatch，I64/U64/
F64/Bool/VarStr/Shared 全变体直搬，Decimal128/SharedDecimal128/Compact
回退行式；U64 超域整批回退保 JSON 精度）+ execute_pax_query 双分支
接线（投影：want_arrow 时 chunk 直拼累积 + offset/limit slice 语义与
行式路径逐字一致 + LIMIT 早停；聚合：组表 rows_to_record_batch 二段
转换）+ 出口 encode_arrow_batches（IPC stream→base64 进 data_arrow，
与 arrow_util 同编码链）。`response_format="arrow"` 触发（v1.6 S4 协商
字段），非 arrow / 直拼回退 → 原 JSON 路径零扰动；ARROW_OUT=1 在
dsqp_pax_baseline 做 A/B 门。**实测**：①四聚合题 json 218.8 vs arrow
206.0ms（~6%，噪声边缘）+ **校验值逐字一致**（等价性成立，含 Q1 六聚
合/组键/混合类型）；②PROJ 投影 case 暴露协议本质——**limit≤10000
硬门**（CapacityExceeded）使 DSQP 出口被钉死在行级分页语义，"百万行
出口装箱税"场景**在协议内不存在**；1 万行出口 json 4.0 vs arrow 3.8ms
（扫描启动成本主导）。**判读修正**：二十~二十三期把"出口行式化"当
DSQP 1.6~3.3× 差距主税的预期**落空**——聚合出口 1~2 行、投影出口被
limit 卡死，出口税占比天然小；差距大头仍在解码链（FORBP/FSST 工艺
极限）。直拼通道保留价值：未来协议放开 limit / streaming 分页 / AI
客户端要列式批时的即得通道（那时收益才兑现）。**回归**：无 feature
门 999/999；payload_formats 门 1005 passed + 2 failed 为
bulk_insert_data_arrow_requires_feature 族——feature-off 语义测在
feature-on 下必败（历史如此，非本刀波及，测名自证）。**遗留锚**：
DSQP 线剩余差距统一归解码链——与 FSST/S1b 跟随池同领地；DSQP 内部
路径（分组/聚合/出口）三件全部排除完毕。

**二十九期（FSST 估容式预分配，2026-09-25 深夜）——kernel 级 -12.5%，
夜间端到端数值污染作废、以探针为准**：

二十八期两遍法在 FSST 不赚的归因（第二遍扫描抵消）成立，但"预分配无用"
推论不成立——改**估容式**：capacity = data_count × (Σsym_lens/sym_count)，
O(sym_count) 一次算好，零额外扫描，纯消 Vec 倍增重分配。实测 decode
lane probe（双缓存关，真裸读口径）：**FSST 2.4→2.1us/帧（-12.5%）**，
356→302ms。**判读**：夜间 DSQP 端到端四题（110.4/46.7/43.1/42.4）劣于
白天档（90/44/34/37）为已知环境污染模式（晚间盘速+系统态，本册二十
五~二十八期反复实证），kernel 级探针为准。**当前解码全景**（本轮探针）：
VAR 9.1us（zstd 91.6% 算法地板）/ FORBP 0.9 / FSST 2.1 / DICT 3.5——
四车道全部打过至少一刀，剩余均在工艺或算法地板。**回归**：storage
1287/1287。**战役收官判读**：解码链可预期收益已取尽；下一层级 =
FSST50（大工程）与 DF 上游线（W2/W3），均已登记。

**三十期（晨窗三臂定裁，2026-09-26 07:54-08:40 清洁窗）——自适应门
最终验证通过，攒批战役收官**：

三臂同窗（同二进制同数据同轮次，唯一变量 = PKS_BATCH_ROWS/自适应门）：
臂A 自适应默认 **816.1ms geomean 27.7**（Q13 11.6）；臂B 全开 872.6/29.4
（Q13 11.9）；臂C 全关 859.7/29.5（Q13 39.5）。**定案三条**：①Q13 攒批
收益坐实 39.5→11.6ms（3.4×，Filter 237→26ms 的 like kernel 批摊逻辑
端到端兑现）；②自适应门全场最优——臂B 全开净输 56.5ms（17 题 concat
税）实证 Like 门选路正确；③**二十四期"Q12 +86% concat 税"归因正式翻案**
：臂A 39.5 vs 臂C 40.2（同二进制同门关）——Q12 与攒批无关，前晚 43~70ms
系轮间噪声+环境漂移。**终局位置**：臂A 816.1 vs 昨晨基线 801.0（无 DICT
刀/无自适应门）——总量持平略优但 Q13 -68%；DICT 刀对 SQL 线收益被轮间
噪声掩盖（-37% × 低占比），以 decode_lane_probe kernel 级数据为准。
**战役收官**：BATCH-15 十六~三十期（DSQP 并行/出口/聚类/bloom/攒批/
DICT/FSST 七刀 + 五项负结果封存）全部落地回写；SQL 线贴地板 1.02×
（816 vs 臂C 859.7 同窗），对 DuckDB 2.0×（引擎税，上游线）；DSQP 线
点查/日期窗反超、分析 1.6~3.3×。遗留：FSST50 大刀（二十八期候选）、
聚类键进 flush 产品化（用户拍板件）、DF 上游线（W2/W3）。
夜间遗留：攒批翻案
与 SQL 线 DICT 刀端到端收益的干净窗口复测（下午三臂）。


**二十八期（DICT 车道考古 + 两遍展开刀，2026-09-25 夜）——DICT -37% 落地，
FSST 同款不赚回退；攒批翻案被同窗对比否决，夜间环境税 +27% 实锤**：

照搬二十七期"仪表先行"打法到 DICT 车道。**刀②**：v5 DICT 读臂两遍展开
（第一遍 null/码域校验 + 码本查长累计总量，第二遍精确预分配拷贝）——
原单遍 Vec::new() 倍增重分配在 1024 行×~10B 值场景 ~10 次重分配+全量
搬运。实测 **DICT 5.4→3.4us/帧（-37%）**，171→107ms；storage 1287/1287。
**刀③ FSST 同款两遍法不赚**（2.4→2.5us/帧）：FSST 帧均值小、倍增次数
少，第一遍扫描成本抵消——回退。**附修**：上期 VAR build 仪表误埋 DICT
分支（from_raw 首个匹配落错），归位。
**攒批翻案复测（同夜双臂同窗对比）**：臂1 自适应（攒批关+Like 门）
1014.1ms / 臂2 全开（PKS_BATCH_ROWS=65536）1045.6ms——全开净输 31.5ms
（Q13 15.1→13.9、Q12 57.1→47.2 两题赚，其余 +42ms 亏）——**翻案否决，
自适应门维持**。**夜间环境税实锤**：凌晨 3:15 无进程窗口双臂 1014/1046
vs 下午 798.7——**+27% 纯环境差**（盘速/页缓存/系统态），与 QQLive 无关
（已关）。**结论链收口**：①二十四期"全量净输 14.6%"的量级含夜间税虚高，
但"全开劣于自适应"的方向性成立；②自适应（Like 门）是正确默认——Q13 类
受益题自动吃到，其余零打扰；③**最终定裁留下午干净窗口三臂复测**（自适应
/全开/全关），登记为遗留；④DICT 刀对 SQL 线同样生效（同一解码路径），
下午复测预期 SQL 线基线 798.7 → ~780 档（DICT -37% × 其占比 14%）。


**二十七期（VAR 车道考古，2026-09-25）——刀① zstd 上下文复用 -7.3%，
四段仪表定案：VAR 91.6% 是纯解压吞吐 = 算法层地板**：

**探针修复（前置资产）**：decode_lane_probe 0.0ms 假象根因 = 帧缓存
命中不计解码（`PKS_FRAME_CACHE_MB` 默认 1024 开着）——探针文档只写
`PKS_BLOCK_CACHE_MB=0`，**双缓存都关才是真裸读口径**（已修文档口径；
教训：缓存层每加一层，仪表口径要同步）。修复后真实分布：VAR 33.4%
402ms（9.3us/帧，单帧最贵）> FSST 29.0% > FORBP 23.2%（S1b 后已最廉
0.8us/帧）> DICT 14.3%。
**刀①**：v5 VAR 读侧 zstd 解压上下文 thread_local 复用（with_v5_zstd
——v4 侧 plan38 S4 同款模式，v5 接线时漏了；裸 bulk::decompress 每次
新建 DCtx）。实测 VAR 402.2→372.8~378.7ms（**9.3→8.6us/帧，-7.3%**），
1283/1283 绿。
**四段仪表定案**（v5_var_seg_snapshot，VAR 分支 offsets/validity/
zstd/build 计时）：zstd 解压 **346.7ms 占 VAR 91.6%**；offsets varint
25.6ms（6.8%，已优化过）、build 9.7ms、validity 1.2ms——别无他税。
**判读**：VAR 剩余 = 纯 zstd 吞吐（SF=2 约 200MB VAR bytes/347ms ≈
580MB/s，level 3 单线程典型值）；改写侧 level 不增速。FSST 车道吃
TPC-H 长串列的边界核实：try_fsst_raw 限单符号 ≤8B（l_comment 类 26B
长串天然进不了）——不是分派 bug 是简化版 FSST 的算法边界。**真突破 =
FSST50 变长符号拼接（"五期收尾刀"的真义），解压是查表拼接 ~GB/s 级
（3-5×），工程量天级——正式登记为独立刀（二十八期候选）**。
本期资产：双缓存口径 + v5_var_seg_snapshot 四段仪表 + with_v5_zstd。








**五期全刀单**（探针先行 → 单刀 → 复测闭环，每刀独立验证）：
一期 FORBP 位解包快路径（27.9→4.5us/帧）→ 二期整型直产 TypedColumn（→2.4us/帧）→
三期 keys 批量 + 位图全零快路径（块级残差 115→46.9ms）→ 四期 DEC128 直产（Q6 decode
21.2→6.1ms）→ 五期 FSST 扁平符号表 + 跳列 Arc 复用（收尾刀，与四期合计 geomean 6.9-7.0ms）。

### 附带：lib-test pre-existing 错误修复 ×5（用户指示"先修了再加"）

`cargo check --lib --tests` 从 5 处错到全绿：
1. executor_core_coverage_supplement_tests.rs：EntityDef 缺 `cluster_by` 字段（补 `cluster_by: None`）；
2. fuzz_no_libfuzzer_tests.rs：import 指向已删的 v4 `read_pax_block_from_slice` → 改指 v5（as 别名保留调用点）；
3. slt_udf_spot_check.rs：`PksDb::from_components` 已私有且扩为 11 参 → 改公开 `open_memory()`（测试只跑无表 SELECT）；
4. plan30_q6_repro_tests.rs：批量工具插错的悬空 `cluster_by: None,`（函数体内非法位置）→ 删除并规整粘连行；
5. pax_table_tests.rs：同款悬空行 → 删除。
（4/5 是同一自动化工具在函数头插字段的翻车——系统性扫描确认全仓仅这两处孤儿。）

## 验证

- `cargo check --lib` 零错误
- `cargo test -p pks-storage --lib v5_` 16/16（含 2 个新 FORBP 边界测试 + pks-format 参考读侧对拍）
- `cargo test -p pks-storage --lib forbp` 4/4
- TPCH SF=2 22✓/0✗（3 轮中位 + 单轮两口径）
- TPCH_VALUE_DIFF=1 值对拍（SF=2 单轮，TPCH_ROUNDS=1）：22/22 双臂（行数 + FNV-1a 指纹）全等，零 diff
- TPCH_VALUE_DIFF=1 值对拍（SF=10 重物化新帧，TPCH_WARMUP=1 TPCH_ROUNDS=3，2026-09-23 01:52）：
  22/22 全等（Q18 归正 58 行 = 地板/DuckDB 同值）；三臂终账 PKS 859.8 / 地板 753.7 / DuckDB 399.4 ms
- `cargo test -p pks-storage --lib` 1283/1283（--test-threads=2，2026-09-22 晚）
- `cargo test -p pks-datafusion --lib --features sql-compat` 592/592（含 date_wide_window_no_false_pruning，2026-09-22 晚）
- 探针复现：`cargo run --release -p pks-storage --example zm_cluster_probe -- benches/tpch_data/2` /
  `PKS_BLOCK_CACHE_MB=0 cargo run --release -p pks-storage --example decode_lane_probe -- benches/tpch_data/2`

## 后续刀序（数据驱动）

1. **VAR 车道二次优化**：S1b 后 VAR 升到解码占比 18.1%（10.5us/帧）——varint 差分 offsets 解码 + zstd 解压是下一主攻点；
2. **S1b 二期（直接产 TypedColumn）**：当前快路径仍走 raw 字节 Vec + fixed_raw_to_typed 中转，直产可再省 2 次分配/拷贝；
3. **join 键动态过滤 + zone_map**（plan39 S8/S13 复活条件）：探针显示 ps_partkey/p_partkey/c_custkey 聚集度 16-19%，动态过滤可吃这一档；
4. **OR join 形状税**（plan44 W2）：Q7 仍是 PKS/DuckDB 最大差距（5.10x），走 DF 上游探针。


**三十期补验（2026-09-26 晨）——A 聚类产品化落地 + 纯产品路径验证**：

TPCH_CLUSTER 语义升级：从"生成器排序实验开关"变为**产品路径**——
lineitem_entity 按 env 挂 `cluster_by: Some("l_shipdate")`，物化 writer
（PaxStreamTableWriter）消费 `entity.cluster_by`：push_row 行进缓冲、
finish 按 cluster_by 排序后统一落块（json_num_or_str_cmp 排序键：Number
数值序/String 字典序/Null 最小）。生成器侧二十期实验分支**移除**（产品
路径接管，行序结果等价）。中途事故与恢复：py 正则切片坐标错位损坏
pax_stream.rs（doc 区插入+import 截断）——该文件会话前干净（HEAD 无
改动），git show HEAD 取回原文后 Edit 重做（教训：跨大文件的 py 正则
坐标必须全文件坐标系）。
**纯产品路径验证**（生成器分支移除后重物化 10c）：Q6 44.2→**26.8ms
（-39%）**、Q12 -44%，revenue/count 校验值与随机桶逐位一致；DSQP 四题
90.3/41.1/33.9/37.4 全线不劣；PROJ 3.3ms 持平。**产品语义**：
CREATE TABLE 带 cluster_by 的表，bulk 物化自动聚类（zone map 收紧），
点查由 idx v3 bloom 兜底（10c 实测 P1 1.47ms）。内存界 = 全表行
（bulk 场景；SF=10 实测 17s 排序+落盘 43s 零回归），大 SF 需外部排序
（登记未来）。


**二十八期回归终态备注**：executor 998/1000 + 2 失败 =
`unimplemented_operation_returns_err`（vector_compact 断言"真实现已上线，
重放应 Ok"）——`dispatch_m_cov_tests.rs` 于 2026-09-25 10:44 被同事更新
（测试先行，实现未落），**与本册二十八期改动零关联**（本册未触碰
VectorCompact 面），按"不碰同事 WIP"纪律留给同事收口。本册自身面全绿：
storage 1287/1287、DSQP 探针值级逐位一致、executor 面无本册相关失败。
