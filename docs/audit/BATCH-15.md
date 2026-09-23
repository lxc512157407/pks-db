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
