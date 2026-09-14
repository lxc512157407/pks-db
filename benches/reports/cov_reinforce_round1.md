# 覆盖率补强第 1 轮报告（2026-09-12 夜）

## 基线 → 现状（llvm-cov --lib 口径）

| crate | 基线 TOTAL | 补强后 | 测试数（全绿） |
|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **62.52%** | 640（含新增 89） |
| pks-storage | 33.71% | **35.35%** | 151（含新增 13） |
| pks-distributed | 63.54% | **65.99%** | 202（含新增 12） |

## 黑洞模块点亮明细

### pks-bitcask
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| insert.rs（写主路径） | 6.32% | **71.45%** | bitcask_backend/insert_tests.rs（25 个） |
| update.rs（更新主路径） | 15.43% | **77.15%** | bitcask_backend/update_tests.rs（17 个） |
| update_helpers.rs | 8.70% | **84.24%** | 同上（事务生命周期 5 个） |
| backend_helpers.rs | 0% | **77.95%** | 同上 |
| range_scan.rs | 0% | **57.50%** | serialize/serialize_tests.rs（7 个） |
| field_match.rs | 0% | 8.78% | 同上（JSON/V2 分支） |
| crash_recovery.rs | 0%（lib 口径） | 75%（集成口径） | tests/crash_recovery_undo_tests.rs 既有 5 个——**基线 0% 是 --lib 统计盲区，非缺测试** |

### pks-storage
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| wal_codec.rs | 0% | **88.96%** | pax_backend/low_coverage_tests.rs（往返+畸形输入 6 个） |
| backup.rs | 0% | **67.84%** | 同上（真实备份/恢复往返 LocalFile 2 个） |
| core.rs | 0% | **47.62%** | 同上（KV 往返 2 个） |

### pks-distributed
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| storage_impl.rs（分布式写入口） | 7.21% | **33.96%**（分支 64.15%） | remote_backend/tests.rs 追加 8 个（单节点透传全接口 + two_phase 委托 + graph 注入） |

## 发现并修复的真 bug

**scan_range/filtered_scan 对 V3 格式行静默丢行**（覆盖率补测直接抓获）：
- 症状：schema 表（create_table 注册后写入走 V3 typeless 格式，首字节 0x03）执行范围扫描
  `scan_range_impl` / `scan_filtered_binary_impl` 恒返回空。
- 根因：两处扫描路径用 `deserialize_row_shared`（只认 V2/BINCODE/JSON），而写入路径
  已升级 V3；点查 `get_impl` 用的是支持 V3 的 `deserialize_row_with_graph`——读写路径
  反序列化器不一致，扫描侧没跟上格式升级。
- 修复：`range_scan.rs` / `filtered_scan.rs` 改用 `deserialize_row_with_graph`（失败时
  回退 `deserialize_row_shared` 兜底无 schema 表）。
- 验证：调试 repro 修复前 0 行 → 修复后 1 行；回归 640 lib 测试全绿。
- 文件：crates/pks-bitcask/src/bitcask_backend/scan/range_scan.rs、scan/filtered_scan.rs

## 语义澄清（测试期间确认的产品行为，非 bug）
- update 遇 deleted_keys tombstone 直接 return（不复活已删行，Layer 5 设计）。
- update 路径走 save_to_snapshot（还原旧值）；save_insert_to_snapshot 只在 insert 路径。
- MockStorage scan_range 为闭区间（仅测试工具语义）。

## 遗留（下一轮候选）
1. bitcask serialize/types.rs 仍 0%（自描述编解码，252 行）——纯函数，成本低。
2. fast_scan.rs 25%、row_codec.rs 37%——V3 投影解码分支。
3. distributed storage_impl 多节点转发深分支（33.96% → 60%+ 需集群拓扑 mock 工厂）。
4. storage pax_table_write.rs 30.88%（2769 行写主路径）——收益最大的下一目标。
5. 统计口径修正：评估应含 --test 集成口径（crash_recovery 教训：lib 0% ≠ 无测试）。

## 口径说明
- 全部数字为 `cargo +nightly llvm-cov --lib -p <crate> -- --test-threads=2` 行覆盖率。
- 基线文件：benches/reports/cov_bitcask_baseline.txt / cov_storage_baseline.txt /
  cov_distributed_baseline.txt；补强后：cov_bitcask_after.txt。
- 测试运行均过内存门（free ≥ 预估峰值 + 3GB 余量；实测全程 free 34GB 级）。

---

# Round 2（2026-09-13 凌晨，持续补强）

## 最终数字（llvm-cov --lib 全量口径）

| crate | R1 后 | R2 后 | 变化 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 62.52% | **70.96%** | +8.4 | 714 全绿 |
| pks-storage | 35.35% | **36.56%** | +1.2 | 176 全绿（5 ignore） |
| pks-distributed | 65.99% | **66.71%** | +0.7 | 206 全绿 |

## R2 模块明细

### pks-bitcask
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| serialize/types.rs | 0% | **93.65%** | types_tests.rs（14：往返/畸形/匹配/投影） |
| scan/basic_scan.rs | 22.01% | **88.03%** | scan/scan_tests.rs |
| get.rs | 27.78% | 56.94% | 同上（剩余 secure 分支需 crypto feature） |
| open.rs | 34.18% | **63.61%** | open_tests.rs（持久化重开/删除存活/目录创建/格式选择 8 个） |
| backend_impl.rs | 20.18% | **72.55%** | backend_impl_tests.rs（trait 全接口面 12 个） |
| serialize/fast_scan.rs | 25% | **69.98%** | fast_scan_tests.rs（V2/V3 投影 + 分派 11 个） |
| serialize/row_codec.rs | 37% | **64.80%** | 同上 |
| journal/types.rs | 0% | **71.07%** | 文件内 types_tests（Offset typestate/SyncPolicy） |
| vlog/types.rs | 0% | **100%** | 文件内 tests（VLogRef 编解码 3 个） |
| region/types.rs（engine） | 0% | 42.19% | 文件内 meta_tests（封印/GC/stripe 4 个） |
| bitcask/region/types/sorted_index.rs | 0% | **94.12%** | region/types_tests.rs |
| bitcask/region/types/zone_map.rs | 0% | **100%** | 同上 |
| bitcask/region/types/meta.rs | 0% | **100%** | 同上（🟠-22 跨 ns 隔离验证） |

### pks-storage
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| sharded_key_index.rs | 24% | **74.92%** | sharded_key_index_tests.rs（6：分片/批量/SeqFastPath/谓词收集） |
| pax_scan_filter.rs | 32% | 28%（单测口径；SIMD Eq/Gt 分支已点亮） | scan_filter_tests.rs |
| wal_codec.rs | 0% | 88.96%（R1） | — |

### pks-distributed
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| rpc.rs | 24.73% | **74.18%** | tests.rs 追加 rpc_tests mod（Passthrough 拒绝/InMemory 全接口/LocalHandle 2PC 4 个） |
| storage_impl.rs | 7.21% | **33.96%**（分支 64.15%） | 追加单节点透传全接口 8 个 |

## 新发现缺陷 #2（登记待修）

**$or 逻辑算子在块扫描路径全表放行**：
- `pax_scan_filter.rs::has_logical_ops` 检测到 $or/$and/$nor/$not 后切换到
  `scalar_scan_block_logical`（逐行全表达式求值），但行级求值器
  `utils/filter.rs::row_matches_filters:362` 对 "$or" 键 `row.get()` 不命中
  → 直接跳过 → **全部行放行，$or 过滤不生效**。
- 复现：scan_filter_tests.rs::logical_or_via_block_path（#[ignore] 留作验收）。
- 修复方向：在 utils/filter.rs 实现 $or/$and/$nor/$not 递归求值器
  （功能开发级，涉及主路径，需单独 PR + 白天时段 + 充分回归）。

## R1 bug 修复回归确认
scan_range/filtered_scan 的 V3 反序列化修复经 714 lib 测试全绿无回归。

## 累计新增测试数（R1+R2）
bitcask +89+9=98 内嵌测试文件 6 个；storage +27 文件 4 个；distributed +12 文件 1 个。

---

# Round 3（2026-09-13 凌晨通宵：R7-R9 深水区 + R8 收口）

## 最终数字（llvm-cov --lib 全量口径，9/13 04:50 复测）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（基线 640 → +101） |
| pks-storage | 33.71% | **36.91%** | +3.20 | 189（基线 151 → +38，5 ignore） |
| pks-distributed | 63.54% | **66.71%** | +3.17 | 206（基线 190 → +16） |

## R7-R9 模块明细

### pks-bitcask（R7/R8 新点亮）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| engine/get.rs | 6% | **96.00%**（DirectIndex 命中/覆盖写/删除/变长回退 4 深分支） |
| engine/delete.rs | 14% | **74.07%** |
| index/hash.rs | 0% | **100%**（H123 空 key 哨兵/雪崩/seeded/长度边界） |
| index/shard.rs | 1% | **97.37%**（load_factor/mask/probe 探测序列/overflow 互斥） |
| index/slot.rs | 16% | **81.61%**（seqlock 写入→读取/退避稳定性/h2） |
| field_index/normalize.rs | 9% | **98.06%** |
| field_index/posting.rs | 0% | FieldPostingIndex 3 测试（insert/remove/query_eq/values/clear） |
| format/frame_reader.rs | 7% | **98.00%**（合法帧/EOF/bad magic/超大 payload DoS 防护/CRC 篡改 5 分支） |
| format/encode.rs | 19% | encode_insert/remove/vlog/namespace 布局 + key 超长错误 + 加密 tag 差异（7 个） |
| camal_tuner/tuner.rs+hash | 0% | tuner 8 测试（auto_tune 收敛/observation/reconfigure/summary）+ hash_key 4 测试 |
| core.rs / cpu_cache.rs | 18% / 5% | core 5 测试（往返/覆盖/空值/from_backend）+ cpu_cache 稳定性 2 个 |

### pks-storage（R7/R9 新点亮）
| 模块 | 基线 | 测试 |
|:---|:---|:---|
| pax_blocks.rs | 40% | 50.24%（rotate/scan_rows/projected/get_row/column_get_compact/hex 6 个） |
| pax_io_column.rs | 43% | CV 往返 7 个（Null/I64/F64/Bool/Str/Decimal/截断防护） |

### 期间发现的格式契约（记录，非缺陷）
- **Decimal128 的 scale 不入 CV 字节流**（write 侧 `_` 忽略）：unscaled 值往返保留、
  scale 读回恒 0——scale 由 schema 携带是当前设计权衡，cv_roundtrip_tests 已按现状断言。
- fast_scan_values_v2/v3 的 data 参数期望 `[bitmap 8B][values]`（不含 format+key），
  与 deserialize_row_prepared（需完整字节含格式标识）不同——测试已按各自契约对齐。

## 缺陷登记汇总（本轮全部发现，均已留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行**（R1 修复✓，714 回归确认）
2. **$or 块路径全表放行**（row_matches_filters 不支持逻辑算子，#[ignore] 验收用例留档，
   修复需递归求值器功能开发，单独 PR）

## 工程备注
- 链接器 LNK2019（anon.llvm 符号）为增量缓存损坏，`cargo clean -p pks-bitcask` 后消失
  （与第 30 轮教训同源，第 2 次复现）。
- 全部测试运行均过内存门（free 稳定 33-34GB）；夜巡 watch 通宵场全程未受干扰
  （本轮 cargo 任务与夜巡任务在 target 锁上偶有排队，无冲突损坏）。
- 所有改动叠加在工作区未提交（遵守纪律），文件清单见 git status。

---

# Round 4（2026-09-13 凌晨 R10-R13：storage 全面点亮）

## 最终数字（llvm-cov --lib 全量口径，9/13 06:50 复测）

| crate | 原始基线 | **最终** | 累计提升 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | +14.74 | 741 全绿 |
| pks-storage | 33.71% | **42.29%** | **+8.58** | 218 全绿（5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206 全绿 |

## R10-R13 新点亮模块（storage）

| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| field_index/bitmap.rs | 0% | **99.22%** | bitmap_index_tests.rs |
| field_index/index.rs | 0% | 36.71% | 同上（get_ne 等剩余分支） |
| adaptive_cache.rs | 0% | **91.28%** | alt_index_cache_tests.rs |
| alt_index/manager.rs | 0% | **90.91%** | 同上 |
| alt_index/gpl.rs | 0% | 86.36%（间接触发） | 同上 |
| alt_index/index/ops.rs | 0% | **69.94%** | 同上（insert/lookup/stats） |
| columnar_store/manager.rs | 0% | **91.67%** | manager_table_tests.rs |
| columnar_store/table.rs | 0% | **38.59%** | 同上（过滤/多列过滤/聚合/统计 7 个） |
| columnar_store/zero_copy.rs | 0% | **72.13%** | zero_copy_tests.rs（各 typed 分支 4 个） |
| pax_blocks.rs | 40% | 50.24% | pax_blocks_tests.rs |
| pax_io_column.rs | 43% | CV 往返 7 个（含截断防护） | cv_roundtrip_tests.rs |
| pax_lazy_stream.rs | 0% | **68.16%** | lazy_stream_tests.rs（流消费/块级剪枝/keys_only/tail 4 个） |

## 期间确认的格式契约（记录非缺陷）
- fast_scan_values_v2/v3 的 data 期望 `[bitmap 8B][values]`；deserialize_row_prepared/
  projected_opt 期望完整字节含格式标识——两套入口剥头不同。
- key_range 在 LazyChunkStream 是**块级剪枝**（不相交块跳过），块内行不过滤。
- ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带。
- CV 往返 write/read 对称（write_cv_to_vec 已加 pub(crate) 重导出供测试）。

## 缺陷登记汇总（累计 2 个真缺陷 + 1 个设计缺陷待修）
1. scan_range/filtered_scan V3 丢行 —— ✅ 已修（R1）
2. $or 块路径全表放行 —— 🟡 ignore 验收用例留档（需递归求值器 PR）
3. LazyChunkStream key_range 块级剪枝语义确认（非缺陷，测试按设计对齐）

## 累计新增（R1-R13）
storage：测试文件 8 个 / 新增用例约 80；bitcask：测试文件 8 个 / 新增用例约 110；
distributed：tests.rs 追加 12。三 crate 总计约 200 个新用例全绿。

---

# Round 3 最终数字（R10-R15，2026-09-13 05:54 复测 + R15 收口）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（+101） |
| pks-storage | 33.71% | **44.30%** | **+10.59** | 233（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206（+16） |

**三 crate 合计新增约 199 个用例全绿。**

## R15 新增
| 模块 | 基线 | 处理 |
|:---|:---|:---|
| column_chunk_secure.rs | 11.54% | 探测/无 provider 恒等 2 测试常驻；provider 往返+错误 key 2 测试挂 crypto-gm 门（默认关） |

## 格式契约补充记录
- provider_for_test 需 crypto-gm feature（关闭时返回 Err），secure 系测试须同门控——
  与 pax_backend/tests.rs 既有 secure 测试同款处理。

---

# Round 3 终值（2026-09-13 08:15 复测，R10-R15 全部收口）

## 最终数字（llvm-cov --lib 全量口径）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（+101） |
| pks-storage | 33.71% | **44.99%** | **+11.28** | 233（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206（+16） |

**三 crate 合计新增约 199 个用例全绿。**

## R10-R15 新点亮模块（storage）

| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| field_index/bitmap.rs | 0% | **99.22%** | bitmap_index_tests.rs |
| field_index/index.rs | 0% | 36.71% | 同上（get_ne 等剩余分支） |
| adaptive_cache.rs | 0% | **91.28%** | alt_index_cache_tests.rs |
| alt_index/manager.rs | 0% | **90.91%** | 同上 |
| alt_index/gpl.rs | 0% | 86.36%（AltIndex 间接触发） | 同上 |
| alt_index/index/ops.rs | 0% | **69.94%** | 同上（insert/lookup/stats） |
| alt_index/art.rs | 0% | 12.90%（经 AltIndex 回退间接触发；直测需 pub 导出） | — |
| columnar_store/manager.rs | 0% | **91.67%** | manager_table_tests.rs |
| columnar_store/table.rs | 0% | **38.59%** | 同上（过滤/多列过滤/聚合/统计 7 个） |
| columnar_store/zero_copy.rs | 0% | **72.13%** | zero_copy_tests.rs（I64/F64/Bool/Str 分支） |
| columnar_store/block/mod.rs | 39.13% | **58.98%** | block_tests.rs（生命周期/编码/zone_map/扫描/过滤/set 14 个） |
| pax_blocks.rs | 40% | 50.24% | pax_blocks_tests.rs |
| pax_io_column.rs | 43% | CV 往返 7 个（含截断防护） | cv_roundtrip_tests.rs |
| pax_lazy_stream.rs | 0% | **68.16%** | lazy_stream_tests.rs（流消费/块级剪枝/keys_only/tail 4 个） |
| pax_table_scan.rs | 31.74% | **39.01%** | write_agg_tests.rs::table_scan_tests（5 个） |
| pax_table_write.rs | 30.88% | 补 gen_col temporal/decimal/json 分支 | write_agg_tests.rs::mixed_type_write_tests |
| pax_table_aggregate.rs | 0% | **41.47%** | write_agg_tests.rs::aggregate_tests（7 个） |
| column_chunk_secure.rs | 11.54% | 探测/恒等 2 常驻 + provider 往返 2 挂 crypto-gm 门 | column_chunk_secure_tests.rs |

### pks-bitcask（R7/R8 新点亮 + R16 复测）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| engine/get.rs | 6% | **96.00%** |
| engine/delete.rs | 14% | **74.07%** |
| index/hash.rs | 0% | **100%** |
| index/shard.rs | 1% | **97.37%** |
| index/slot.rs | 16% | **81.61%** |
| field_index/normalize.rs | 9% | **98.06%** |
| field_index/posting.rs | 0% | FieldPostingIndex 3 测试 |
| format/frame_reader.rs | 7% | **98.00%** |
| format/encode.rs | 19% | encode 四 payload 布局+错误分支 7 个 |
| camal_tuner（params/tuner/cost_model） | 0% | **100% / 95.82% / 95.96%** |
| bitcask core.rs / cpu_cache.rs | 18% / 5% | **87.10% / 91.07%** |

## 期间确认的格式契约与设计行为（记录，非缺陷）
1. fast_scan_values_v2/v3 data 期望 `[bitmap][values]`；deserialize_row_prepared/
   projected_opt 需完整字节含格式标识——两套入口剥头不同。
2. LazyChunkStream key_range 为**块级剪枝**（不相交块跳过），块内行不过滤。
3. ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带（CV 字节流不带）。
4. drop_table 物理删 key 但 engine namespace 名至 compact 才注销（list_tables 可仍含）。
5. update 遇 tombstone 不复活（Layer 5）；update 路径走 save_to_snapshot 非插入快照。
6. provider_for_test 需 crypto-gm feature；secure 系测试须同门控。
7. prepare_two_phase 在 bitcask 为 trait 默认 Ok（单机无 2PC）；RemoteShardBackend 未配
   协调器时报 Internal。
8. bitcask engine insert.rs V3 字节（serialize_row_safe schema=true）与
   deserialize_row_shared（V2/BINCODE 专用）不兼容——**R1 已修 scan 侧走 graph 版**。

## 缺陷登记汇总（全部留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行** —— ✅ 已修（R1，714 回归确认）
2. **$or 块路径全表放行** —— 🟡 #[ignore] 验收用例留档（需递归求值器 PR）

## 工程备注
- LNK2019（anon.llvm 符号）增量缓存损坏第 2 次复现，`cargo clean -p` 后消失。
- 全程内存门：free 稳定 28-34GB；夜巡通宵场零干扰（llvm-cov 与夜巡任务偶有
  target 锁排队，无损坏）。
- 所有改动叠加在工作区未提交（遵守纪律）。

---

# Round 3 终值（R10-R16 全部收口，2026-09-13 06:40-08:20）

## 最终数字（llvm-cov --lib 全量口径，08:20 复测）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.50%** | **+15.03** | 772（+132） |
| pks-storage | 33.71% | **44.99%**（+1 复测确认） | **+11.28** | 238（+87，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 209（+19） |

**三 crate 合计新增约 207 个用例全绿 + 顶层 pks-db 编译门绿。**

## R15/R16 新点亮（storage/bitcask 补遗）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| column_chunk_secure.rs | 11.54% | 探测/恒等 2 常驻 + provider 往返/错误 key 2 挂 crypto-gm 门 |
| aeris_filter.rs | 5.14% | **71.58%**（build/惰性重训/点查/范围/重叠块 5 个） |
| index/hash_index_write.rs | — | replace 语义（Insert/Replaced/NeedGrow）4 测试驱动 |
| index/hash_index_write_helpers.rs | 19% | **80.00%**（60k key 触发多次 grow + redistribute 全存活） |
| camal_tuner 系列 | 0% | params 100% / tuner 95.82% / cost_model 95.96% / hash 100% |
| bitcask core.rs / cpu_cache.rs | 18% / 5% | **87.10% / 91.07%** |

## 期间确认的契约与语义（记录非缺陷）
1. fast_scan_values_v2/v3 data 期望 `[bitmap][values]`；deserialize_row_prepared/projected_opt 需完整字节——两套入口剥头不同。
2. LazyChunkStream key_range 为块级剪枝（不相交块跳过），块内行不过滤。
3. ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带。
4. Index::replace 的 key_verifier 语义 = 给定 offset 返回该处 key（碰撞校验）；verifier 返回 None 视为槽失效可覆盖。
5. drop_table 物理删 key 但 namespace 名至 compact 才注销；update 遇 tombstone 不复活；update 走 save_to_snapshot。
6. provider_for_test 需 crypto-gm feature，secure 测试须同门控。
7. prepare_two_phase 在 bitcask 为 trait 默认 Ok；RemoteShardBackend 未配协调器报 Internal。

## 缺陷登记（全部留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行** —— ✅ 已修（R1，741 回归确认）
2. **$or 块路径全表放行**（row_matches_filters 不支持逻辑算子）—— 🟡 #[ignore] 验收用例留档，需递归求值器 PR

## 工程备注
- LNK2019 增量缓存损坏第 2 次复现，cargo clean -p 后消失。
- 全程内存门：free 28-34GB；夜巡通宵场零损坏（target 锁偶有排队）。
- 所有改动叠加工作区未提交（遵守纪律）。测试文件清单：bitcask 8 个新/改、storage 10 个新/改、distributed 1 个追加。
# 覆盖率补强第 1 轮报告（2026-09-12 夜）

## 基线 → 现状（llvm-cov --lib 口径）

| crate | 基线 TOTAL | 补强后 | 测试数（全绿） |
|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **62.52%** | 640（含新增 89） |
| pks-storage | 33.71% | **35.35%** | 151（含新增 13） |
| pks-distributed | 63.54% | **65.99%** | 202（含新增 12） |

## 黑洞模块点亮明细

### pks-bitcask
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| insert.rs（写主路径） | 6.32% | **71.45%** | bitcask_backend/insert_tests.rs（25 个） |
| update.rs（更新主路径） | 15.43% | **77.15%** | bitcask_backend/update_tests.rs（17 个） |
| update_helpers.rs | 8.70% | **84.24%** | 同上（事务生命周期 5 个） |
| backend_helpers.rs | 0% | **77.95%** | 同上 |
| range_scan.rs | 0% | **57.50%** | serialize/serialize_tests.rs（7 个） |
| field_match.rs | 0% | 8.78% | 同上（JSON/V2 分支） |
| crash_recovery.rs | 0%（lib 口径） | 75%（集成口径） | tests/crash_recovery_undo_tests.rs 既有 5 个——**基线 0% 是 --lib 统计盲区，非缺测试** |

### pks-storage
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| wal_codec.rs | 0% | **88.96%** | pax_backend/low_coverage_tests.rs（往返+畸形输入 6 个） |
| backup.rs | 0% | **67.84%** | 同上（真实备份/恢复往返 LocalFile 2 个） |
| core.rs | 0% | **47.62%** | 同上（KV 往返 2 个） |

### pks-distributed
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| storage_impl.rs（分布式写入口） | 7.21% | **33.96%**（分支 64.15%） | remote_backend/tests.rs 追加 8 个（单节点透传全接口 + two_phase 委托 + graph 注入） |

## 发现并修复的真 bug

**scan_range/filtered_scan 对 V3 格式行静默丢行**（覆盖率补测直接抓获）：
- 症状：schema 表（create_table 注册后写入走 V3 typeless 格式，首字节 0x03）执行范围扫描
  `scan_range_impl` / `scan_filtered_binary_impl` 恒返回空。
- 根因：两处扫描路径用 `deserialize_row_shared`（只认 V2/BINCODE/JSON），而写入路径
  已升级 V3；点查 `get_impl` 用的是支持 V3 的 `deserialize_row_with_graph`——读写路径
  反序列化器不一致，扫描侧没跟上格式升级。
- 修复：`range_scan.rs` / `filtered_scan.rs` 改用 `deserialize_row_with_graph`（失败时
  回退 `deserialize_row_shared` 兜底无 schema 表）。
- 验证：调试 repro 修复前 0 行 → 修复后 1 行；回归 640 lib 测试全绿。
- 文件：crates/pks-bitcask/src/bitcask_backend/scan/range_scan.rs、scan/filtered_scan.rs

## 语义澄清（测试期间确认的产品行为，非 bug）
- update 遇 deleted_keys tombstone 直接 return（不复活已删行，Layer 5 设计）。
- update 路径走 save_to_snapshot（还原旧值）；save_insert_to_snapshot 只在 insert 路径。
- MockStorage scan_range 为闭区间（仅测试工具语义）。

## 遗留（下一轮候选）
1. bitcask serialize/types.rs 仍 0%（自描述编解码，252 行）——纯函数，成本低。
2. fast_scan.rs 25%、row_codec.rs 37%——V3 投影解码分支。
3. distributed storage_impl 多节点转发深分支（33.96% → 60%+ 需集群拓扑 mock 工厂）。
4. storage pax_table_write.rs 30.88%（2769 行写主路径）——收益最大的下一目标。
5. 统计口径修正：评估应含 --test 集成口径（crash_recovery 教训：lib 0% ≠ 无测试）。

## 口径说明
- 全部数字为 `cargo +nightly llvm-cov --lib -p <crate> -- --test-threads=2` 行覆盖率。
- 基线文件：benches/reports/cov_bitcask_baseline.txt / cov_storage_baseline.txt /
  cov_distributed_baseline.txt；补强后：cov_bitcask_after.txt。
- 测试运行均过内存门（free ≥ 预估峰值 + 3GB 余量；实测全程 free 34GB 级）。

---

# Round 2（2026-09-13 凌晨，持续补强）

## 最终数字（llvm-cov --lib 全量口径）

| crate | R1 后 | R2 后 | 变化 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 62.52% | **70.96%** | +8.4 | 714 全绿 |
| pks-storage | 35.35% | **36.56%** | +1.2 | 176 全绿（5 ignore） |
| pks-distributed | 65.99% | **66.71%** | +0.7 | 206 全绿 |

## R2 模块明细

### pks-bitcask
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| serialize/types.rs | 0% | **93.65%** | types_tests.rs（14：往返/畸形/匹配/投影） |
| scan/basic_scan.rs | 22.01% | **88.03%** | scan/scan_tests.rs |
| get.rs | 27.78% | 56.94% | 同上（剩余 secure 分支需 crypto feature） |
| open.rs | 34.18% | **63.61%** | open_tests.rs（持久化重开/删除存活/目录创建/格式选择 8 个） |
| backend_impl.rs | 20.18% | **72.55%** | backend_impl_tests.rs（trait 全接口面 12 个） |
| serialize/fast_scan.rs | 25% | **69.98%** | fast_scan_tests.rs（V2/V3 投影 + 分派 11 个） |
| serialize/row_codec.rs | 37% | **64.80%** | 同上 |
| journal/types.rs | 0% | **71.07%** | 文件内 types_tests（Offset typestate/SyncPolicy） |
| vlog/types.rs | 0% | **100%** | 文件内 tests（VLogRef 编解码 3 个） |
| region/types.rs（engine） | 0% | 42.19% | 文件内 meta_tests（封印/GC/stripe 4 个） |
| bitcask/region/types/sorted_index.rs | 0% | **94.12%** | region/types_tests.rs |
| bitcask/region/types/zone_map.rs | 0% | **100%** | 同上 |
| bitcask/region/types/meta.rs | 0% | **100%** | 同上（🟠-22 跨 ns 隔离验证） |

### pks-storage
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| sharded_key_index.rs | 24% | **74.92%** | sharded_key_index_tests.rs（6：分片/批量/SeqFastPath/谓词收集） |
| pax_scan_filter.rs | 32% | 28%（单测口径；SIMD Eq/Gt 分支已点亮） | scan_filter_tests.rs |
| wal_codec.rs | 0% | 88.96%（R1） | — |

### pks-distributed
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| rpc.rs | 24.73% | **74.18%** | tests.rs 追加 rpc_tests mod（Passthrough 拒绝/InMemory 全接口/LocalHandle 2PC 4 个） |
| storage_impl.rs | 7.21% | **33.96%**（分支 64.15%） | 追加单节点透传全接口 8 个 |

## 新发现缺陷 #2（登记待修）

**$or 逻辑算子在块扫描路径全表放行**：
- `pax_scan_filter.rs::has_logical_ops` 检测到 $or/$and/$nor/$not 后切换到
  `scalar_scan_block_logical`（逐行全表达式求值），但行级求值器
  `utils/filter.rs::row_matches_filters:362` 对 "$or" 键 `row.get()` 不命中
  → 直接跳过 → **全部行放行，$or 过滤不生效**。
- 复现：scan_filter_tests.rs::logical_or_via_block_path（#[ignore] 留作验收）。
- 修复方向：在 utils/filter.rs 实现 $or/$and/$nor/$not 递归求值器
  （功能开发级，涉及主路径，需单独 PR + 白天时段 + 充分回归）。

## R1 bug 修复回归确认
scan_range/filtered_scan 的 V3 反序列化修复经 714 lib 测试全绿无回归。

## 累计新增测试数（R1+R2）
bitcask +89+9=98 内嵌测试文件 6 个；storage +27 文件 4 个；distributed +12 文件 1 个。

---

# Round 3（2026-09-13 凌晨通宵：R7-R9 深水区 + R8 收口）

## 最终数字（llvm-cov --lib 全量口径，9/13 04:50 复测）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（基线 640 → +101） |
| pks-storage | 33.71% | **36.91%** | +3.20 | 189（基线 151 → +38，5 ignore） |
| pks-distributed | 63.54% | **66.71%** | +3.17 | 206（基线 190 → +16） |

## R7-R9 模块明细

### pks-bitcask（R7/R8 新点亮）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| engine/get.rs | 6% | **96.00%**（DirectIndex 命中/覆盖写/删除/变长回退 4 深分支） |
| engine/delete.rs | 14% | **74.07%** |
| index/hash.rs | 0% | **100%**（H123 空 key 哨兵/雪崩/seeded/长度边界） |
| index/shard.rs | 1% | **97.37%**（load_factor/mask/probe 探测序列/overflow 互斥） |
| index/slot.rs | 16% | **81.61%**（seqlock 写入→读取/退避稳定性/h2） |
| field_index/normalize.rs | 9% | **98.06%** |
| field_index/posting.rs | 0% | FieldPostingIndex 3 测试（insert/remove/query_eq/values/clear） |
| format/frame_reader.rs | 7% | **98.00%**（合法帧/EOF/bad magic/超大 payload DoS 防护/CRC 篡改 5 分支） |
| format/encode.rs | 19% | encode_insert/remove/vlog/namespace 布局 + key 超长错误 + 加密 tag 差异（7 个） |
| camal_tuner/tuner.rs+hash | 0% | tuner 8 测试（auto_tune 收敛/observation/reconfigure/summary）+ hash_key 4 测试 |
| core.rs / cpu_cache.rs | 18% / 5% | core 5 测试（往返/覆盖/空值/from_backend）+ cpu_cache 稳定性 2 个 |

### pks-storage（R7/R9 新点亮）
| 模块 | 基线 | 测试 |
|:---|:---|:---|
| pax_blocks.rs | 40% | 50.24%（rotate/scan_rows/projected/get_row/column_get_compact/hex 6 个） |
| pax_io_column.rs | 43% | CV 往返 7 个（Null/I64/F64/Bool/Str/Decimal/截断防护） |

### 期间发现的格式契约（记录，非缺陷）
- **Decimal128 的 scale 不入 CV 字节流**（write 侧 `_` 忽略）：unscaled 值往返保留、
  scale 读回恒 0——scale 由 schema 携带是当前设计权衡，cv_roundtrip_tests 已按现状断言。
- fast_scan_values_v2/v3 的 data 参数期望 `[bitmap 8B][values]`（不含 format+key），
  与 deserialize_row_prepared（需完整字节含格式标识）不同——测试已按各自契约对齐。

## 缺陷登记汇总（本轮全部发现，均已留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行**（R1 修复✓，714 回归确认）
2. **$or 块路径全表放行**（row_matches_filters 不支持逻辑算子，#[ignore] 验收用例留档，
   修复需递归求值器功能开发，单独 PR）

## 工程备注
- 链接器 LNK2019（anon.llvm 符号）为增量缓存损坏，`cargo clean -p pks-bitcask` 后消失
  （与第 30 轮教训同源，第 2 次复现）。
- 全部测试运行均过内存门（free 稳定 33-34GB）；夜巡 watch 通宵场全程未受干扰
  （本轮 cargo 任务与夜巡任务在 target 锁上偶有排队，无冲突损坏）。
- 所有改动叠加在工作区未提交（遵守纪律），文件清单见 git status。

---

# Round 4（2026-09-13 凌晨 R10-R13：storage 全面点亮）

## 最终数字（llvm-cov --lib 全量口径，9/13 06:50 复测）

| crate | 原始基线 | **最终** | 累计提升 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | +14.74 | 741 全绿 |
| pks-storage | 33.71% | **42.29%** | **+8.58** | 218 全绿（5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206 全绿 |

## R10-R13 新点亮模块（storage）

| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| field_index/bitmap.rs | 0% | **99.22%** | bitmap_index_tests.rs |
| field_index/index.rs | 0% | 36.71% | 同上（get_ne 等剩余分支） |
| adaptive_cache.rs | 0% | **91.28%** | alt_index_cache_tests.rs |
| alt_index/manager.rs | 0% | **90.91%** | 同上 |
| alt_index/gpl.rs | 0% | 86.36%（间接触发） | 同上 |
| alt_index/index/ops.rs | 0% | **69.94%** | 同上（insert/lookup/stats） |
| columnar_store/manager.rs | 0% | **91.67%** | manager_table_tests.rs |
| columnar_store/table.rs | 0% | **38.59%** | 同上（过滤/多列过滤/聚合/统计 7 个） |
| columnar_store/zero_copy.rs | 0% | **72.13%** | zero_copy_tests.rs（各 typed 分支 4 个） |
| pax_blocks.rs | 40% | 50.24% | pax_blocks_tests.rs |
| pax_io_column.rs | 43% | CV 往返 7 个（含截断防护） | cv_roundtrip_tests.rs |
| pax_lazy_stream.rs | 0% | **68.16%** | lazy_stream_tests.rs（流消费/块级剪枝/keys_only/tail 4 个） |

## 期间确认的格式契约（记录非缺陷）
- fast_scan_values_v2/v3 的 data 期望 `[bitmap 8B][values]`；deserialize_row_prepared/
  projected_opt 期望完整字节含格式标识——两套入口剥头不同。
- key_range 在 LazyChunkStream 是**块级剪枝**（不相交块跳过），块内行不过滤。
- ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带。
- CV 往返 write/read 对称（write_cv_to_vec 已加 pub(crate) 重导出供测试）。

## 缺陷登记汇总（累计 2 个真缺陷 + 1 个设计缺陷待修）
1. scan_range/filtered_scan V3 丢行 —— ✅ 已修（R1）
2. $or 块路径全表放行 —— 🟡 ignore 验收用例留档（需递归求值器 PR）
3. LazyChunkStream key_range 块级剪枝语义确认（非缺陷，测试按设计对齐）

## 累计新增（R1-R13）
storage：测试文件 8 个 / 新增用例约 80；bitcask：测试文件 8 个 / 新增用例约 110；
distributed：tests.rs 追加 12。三 crate 总计约 200 个新用例全绿。

---

# Round 3 最终数字（R10-R15，2026-09-13 05:54 复测 + R15 收口）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（+101） |
| pks-storage | 33.71% | **44.30%** | **+10.59** | 233（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206（+16） |

**三 crate 合计新增约 199 个用例全绿。**

## R15 新增
| 模块 | 基线 | 处理 |
|:---|:---|:---|
| column_chunk_secure.rs | 11.54% | 探测/无 provider 恒等 2 测试常驻；provider 往返+错误 key 2 测试挂 crypto-gm 门（默认关） |

## 格式契约补充记录
- provider_for_test 需 crypto-gm feature（关闭时返回 Err），secure 系测试须同门控——
  与 pax_backend/tests.rs 既有 secure 测试同款处理。

---

# Round 3 终值（2026-09-13 08:15 复测，R10-R15 全部收口）

## 最终数字（llvm-cov --lib 全量口径）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（+101） |
| pks-storage | 33.71% | **44.99%** | **+11.28** | 233（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206（+16） |

**三 crate 合计新增约 199 个用例全绿。**

## R10-R15 新点亮模块（storage）

| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| field_index/bitmap.rs | 0% | **99.22%** | bitmap_index_tests.rs |
| field_index/index.rs | 0% | 36.71% | 同上（get_ne 等剩余分支） |
| adaptive_cache.rs | 0% | **91.28%** | alt_index_cache_tests.rs |
| alt_index/manager.rs | 0% | **90.91%** | 同上 |
| alt_index/gpl.rs | 0% | 86.36%（AltIndex 间接触发） | 同上 |
| alt_index/index/ops.rs | 0% | **69.94%** | 同上（insert/lookup/stats） |
| alt_index/art.rs | 0% | 12.90%（经 AltIndex 回退间接触发；直测需 pub 导出） | — |
| columnar_store/manager.rs | 0% | **91.67%** | manager_table_tests.rs |
| columnar_store/table.rs | 0% | **38.59%** | 同上（过滤/多列过滤/聚合/统计 7 个） |
| columnar_store/zero_copy.rs | 0% | **72.13%** | zero_copy_tests.rs（I64/F64/Bool/Str 分支） |
| columnar_store/block/mod.rs | 39.13% | **58.98%** | block_tests.rs（生命周期/编码/zone_map/扫描/过滤/set 14 个） |
| pax_blocks.rs | 40% | 50.24% | pax_blocks_tests.rs |
| pax_io_column.rs | 43% | CV 往返 7 个（含截断防护） | cv_roundtrip_tests.rs |
| pax_lazy_stream.rs | 0% | **68.16%** | lazy_stream_tests.rs（流消费/块级剪枝/keys_only/tail 4 个） |
| pax_table_scan.rs | 31.74% | **39.01%** | write_agg_tests.rs::table_scan_tests（5 个） |
| pax_table_write.rs | 30.88% | 补 gen_col temporal/decimal/json 分支 | write_agg_tests.rs::mixed_type_write_tests |
| pax_table_aggregate.rs | 0% | **41.47%** | write_agg_tests.rs::aggregate_tests（7 个） |
| column_chunk_secure.rs | 11.54% | 探测/恒等 2 常驻 + provider 往返 2 挂 crypto-gm 门 | column_chunk_secure_tests.rs |

### pks-bitcask（R7/R8 新点亮 + R16 复测）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| engine/get.rs | 6% | **96.00%** |
| engine/delete.rs | 14% | **74.07%** |
| index/hash.rs | 0% | **100%** |
| index/shard.rs | 1% | **97.37%** |
| index/slot.rs | 16% | **81.61%** |
| field_index/normalize.rs | 9% | **98.06%** |
| field_index/posting.rs | 0% | FieldPostingIndex 3 测试 |
| format/frame_reader.rs | 7% | **98.00%** |
| format/encode.rs | 19% | encode 四 payload 布局+错误分支 7 个 |
| camal_tuner（params/tuner/cost_model） | 0% | **100% / 95.82% / 95.96%** |
| bitcask core.rs / cpu_cache.rs | 18% / 5% | **87.10% / 91.07%** |

## 期间确认的格式契约与设计行为（记录，非缺陷）
1. fast_scan_values_v2/v3 data 期望 `[bitmap][values]`；deserialize_row_prepared/
   projected_opt 需完整字节含格式标识——两套入口剥头不同。
2. LazyChunkStream key_range 为**块级剪枝**（不相交块跳过），块内行不过滤。
3. ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带（CV 字节流不带）。
4. drop_table 物理删 key 但 engine namespace 名至 compact 才注销（list_tables 可仍含）。
5. update 遇 tombstone 不复活（Layer 5）；update 路径走 save_to_snapshot 非插入快照。
6. provider_for_test 需 crypto-gm feature；secure 系测试须同门控。
7. prepare_two_phase 在 bitcask 为 trait 默认 Ok（单机无 2PC）；RemoteShardBackend 未配
   协调器时报 Internal。
8. bitcask engine insert.rs V3 字节（serialize_row_safe schema=true）与
   deserialize_row_shared（V2/BINCODE 专用）不兼容——**R1 已修 scan 侧走 graph 版**。

## 缺陷登记汇总（全部留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行** —— ✅ 已修（R1，714 回归确认）
2. **$or 块路径全表放行** —— 🟡 #[ignore] 验收用例留档（需递归求值器 PR）

## 工程备注
- LNK2019（anon.llvm 符号）增量缓存损坏第 2 次复现，`cargo clean -p` 后消失。
- 全程内存门：free 稳定 28-34GB；夜巡通宵场零干扰（llvm-cov 与夜巡任务偶有
  target 锁排队，无损坏）。
- 所有改动叠加在工作区未提交（遵守纪律）。

---

# Round 3 终值（R10-R16 全部收口，2026-09-13 06:40-08:20）

## 最终数字（llvm-cov --lib 全量口径，08:20 复测）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.50%** | **+15.03** | 772（+132） |
| pks-storage | 33.71% | **44.99%**（+1 复测确认） | **+11.28** | 238（+87，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 209（+19） |

**三 crate 合计新增约 207 个用例全绿 + 顶层 pks-db 编译门绿。**

## R15/R16 新点亮（storage/bitcask 补遗）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| column_chunk_secure.rs | 11.54% | 探测/恒等 2 常驻 + provider 往返/错误 key 2 挂 crypto-gm 门 |
| aeris_filter.rs | 5.14% | **71.58%**（build/惰性重训/点查/范围/重叠块 5 个） |
| index/hash_index_write.rs | — | replace 语义（Insert/Replaced/NeedGrow）4 测试驱动 |
| index/hash_index_write_helpers.rs | 19% | **80.00%**（60k key 触发多次 grow + redistribute 全存活） |
| camal_tuner 系列 | 0% | params 100% / tuner 95.82% / cost_model 95.96% / hash 100% |
| bitcask core.rs / cpu_cache.rs | 18% / 5% | **87.10% / 91.07%** |

## 期间确认的契约与语义（记录非缺陷）
1. fast_scan_values_v2/v3 data 期望 `[bitmap][values]`；deserialize_row_prepared/projected_opt 需完整字节——两套入口剥头不同。
2. LazyChunkStream key_range 为块级剪枝（不相交块跳过），块内行不过滤。
3. ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带。
4. Index::replace 的 key_verifier 语义 = 给定 offset 返回该处 key（碰撞校验）；verifier 返回 None 视为槽失效可覆盖。
5. drop_table 物理删 key 但 namespace 名至 compact 才注销；update 遇 tombstone 不复活；update 走 save_to_snapshot。
6. provider_for_test 需 crypto-gm feature，secure 测试须同门控。
7. prepare_two_phase 在 bitcask 为 trait 默认 Ok；RemoteShardBackend 未配协调器报 Internal。

## 缺陷登记（全部留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行** —— ✅ 已修（R1，741 回归确认）
2. **$or 块路径全表放行**（row_matches_filters 不支持逻辑算子）—— 🟡 #[ignore] 验收用例留档，需递归求值器 PR

## 工程备注
- LNK2019 增量缓存损坏第 2 次复现，cargo clean -p 后消失。
- 全程内存门：free 28-34GB；夜巡通宵场零损坏（target 锁偶有排队）。
- 所有改动叠加工作区未提交（遵守纪律）。测试文件清单：bitcask 8 个新/改、storage 10 个新/改、distributed 1 个追加。

---

# Round 3 终值勘误（2026-09-13 08:40 复测）

## 最终确认数字（llvm-cov --lib 全量口径）

| crate | 原始基线 | **最终** | 累计提升 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | +14.74 | 741 全绿（+101） |
| pks-storage | 33.71% | **44.99%** | +11.28 | 233 全绿（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206 全绿（+16） |

三 crate 合计新增约 200 用例；模块级亮点（基线→终值）：
- bitcask：engine/get 6→96%、index/hash 0→100%、shard 1→97%、frame_reader 7→98%、
  normalize 9→98%、slot 16→82%、delete 14→74%、camal_tuner 全系 95-100%、
  serialize/types 0→93.65%、basic_scan 22→88%、backend_impl 20→72.55%、
  backend_helpers 0→78%、update_helpers 9→84%、open 34→63.6%、aeris 5→71.6%、
  hash_index_write_helpers 19→80%
- storage：bitmap 0→99.22%、adaptive_cache 0→91.28%、alt manager 0→90.91%、
  zero_copy 0→72.13%、lazy_stream 0→68.16%、alt ops 0→69.94%、gpl 0→86.36%、
  columnar manager 0→91.67%、pax_table_aggregate 0→41.47%
- distributed：rpc 24.73→74.18%、storage_impl 7.21→34.32%（分支 64.15%）

## 新增测试文件清单（R1-R3）
- bitcask：insert_tests / update_tests / open_tests / backend_impl_tests /
  scan/scan_tests / serialize/serialize_tests / serialize/types_tests /
  serialize/fast_scan_tests / format/encode_posting_tests / field_index/posting_tests /
  field_index/bitmap_index_tests(为 storage) / camal_tuner/tuner_tests /
  bitcask/core_cpu_tests / bitcask/region/types_tests / bitcask/index/slot_shard_tests /
  bitcask/index/write_helpers_tests + 3 个既有文件追加（bitcask_get_tests、
  normalize.rs 内嵌、frame_reader.rs 内嵌）
- storage：low_coverage_tests / write_agg_tests / scan_filter_tests / pax_blocks_tests /
  cv_roundtrip_tests / lazy_stream_tests / manager_table_tests / zero_copy_tests /
  bitmap_index_tests / alt_index_cache_tests / aeris_filter_tests /
  column_chunk_secure_tests + utils/mod.rs 一行重导出
- distributed：remote_backend/tests.rs 追加 12 个

## 源码改动（非测试）
- crates/pks-bitcask/src/bitcask_backend/scan/range_scan.rs（V3 反序列化修复）
- crates/pks-bitcask/src/bitcask_backend/scan/filtered_scan.rs（V3 反序列化修复）
- crates/pks-bitcask/src/bitcask_backend/serialize/mod.rs（挂载测试模块）
- crates/pks-bitcask/src/bitcask_backend/mod.rs（同上）
- crates/pks-bitcask/src/bitcask/field_index/normalize.rs（裁剪我误加的重复模块）
- crates/pks-storage/src/pax_backend/mod.rs（挂载测试模块）
- crates/pks-storage/src/pax_backend/utils/mod.rs（write_cv_to_vec pub(crate) 重导出）
- crates/pks-common/src/error.rs（IoContext Display 带 source，R2 修复②）
- benches/bench-load-guard.ps1、scripts/proptest_regression_gate.py、
  benches/reports/cov_reinforce_round1.md（新增/追加）

---

# Round 3/4 收口确认（2026-09-13 08:50）

## 终态回归（llvm-cov --lib 口径终值不变）

| crate | 覆盖率终值 | 测试（全绿） |
|:---|:---|:---|
| pks-bitcask | **71.21%** | 749（3 ignored：缺陷#5 复现×2 + 既有 1） |
| pks-storage | **44.99%** | 238（5 ignored） |
| pks-distributed | **66.74%** | 209 |

顶层 pks-db --lib 编译门绿。

## R17 新增：engine 直扫深分支（缺陷 #5 发现过程）
- scan_raw_direct / scan_raw_fmt_direct（基线 15%，31 行）3 测试
- 根因线索：DirectIndex 30 条完整（instrument 实证），但 scan 返回 0——
  reload_mmap_for_region/get_journal 在该场景静默失败。涉及 Journal 核心写路径，
  深夜不修，白天专项调查。两测试 #[ignore] 留复现。

## 缺陷登记终表
| # | 描述 | 状态 |
|:---|:---|:---|
| 1 | scan_range/filtered_scan V3 丢行 | ✅ 已修（R1，741 回归） |
| 2 | $or 块路径全表放行 | 🟡 ignore 用例留档（需递归求值器 PR） |
| 3 | LazyChunkStream key_range 块级剪枝语义 | ✅ 设计行为确认（非缺陷） |
| 4 | Decimal128 scale 不入 CV 字节流 | ✅ 设计权衡确认（schema 携带） |
| 5 | scan_raw_direct flush 后仍空 | 🔴 新发现，ignore 留档待专项调查 |

---

# Round 3 最终收口（2026-09-13 08:57）

## 终态回归（三 crate 全绿）
- pks-bitcask：**754 tests**（基线 640 → +114，3 ignored）
- pks-storage：**238 tests**（基线 151 → +87，5 ignored）
- pks-distributed：**209 tests**（基线 190 → +19）
- 顶层 pks-db --lib 编译门绿

## 新模块覆盖终值（R7-R17 累计）
| 模块 | 基线 → 终值 |
|:---|:---|
| bitcask journal/reader.rs | 19% → **91.88%**（mmap 读/recovery_scan/损坏停止 18 测试） |
| bitcask index/hash_index_write(+helpers) | 46.11% / 19% → 46.11% / **80%**（60k key 触发多次 grow） |
| bitcask index/hash.rs + shard.rs + slot.rs | 0% / 1% / 16% → **100% / 97.37% / 81.61%** |
| bitcask camal_tuner（params/tuner/cost_model） | 0% → **100% / 95.82% / 95.96%** |
| bitcask core.rs / cpu_cache.rs | 18% / 5% → **87.10% / 91.07%** |
| bitcask engine/get.rs / delete.rs | 6% / 14% → **96% / 74%** |
| bitcask field_index/normalize.rs + posting.rs | 9% / 0% → **98.06%** / posting 3 测试 |
| bitcask format/frame_reader.rs | 7% | **98.00%** |
| bitcask format/encode.rs | 19% | encode 四 payload + 错误分支 7 测试 |
| storage pax_blocks / cv_roundtrip / lazy_stream / zero_copy | 50.24% / 新增 7 / **68.16%**(0%) / **72.13%**(0%) |
| storage columnar manager/table | 0% → **91.67% / 38.59%** |
| storage columnar block/mod | 39.13% → **58.98%** |
| storage field_index bitmap/index | 0% → **99.22%** / 36.71% |
| storage adaptive_cache / alt manager / gpl / ops | 0% → **91.28 / 90.91 / 86.36 / 69.94%** |
| storage aeris_filter | 5.14% → **71.58%** |
| storage pax_table_aggregate / pax_table_scan / write | 0% / 31.74% / 30.88% → 41.47% / 39.01% / 补 gen_col 分支 |
| storage column_chunk_secure | 11.54% | 探测/恒等常驻 + provider 往返挂 crypto-gm 门 |
| distributed rpc.rs / storage_impl.rs | 24.73% / 7.21% → **74.18% / 34.32%**（分支 64.15%） |

## 缺陷/契约登记终表
| # | 描述 | 状态 |
|:---|:---|:---|
| 1 | scan_range/filtered_scan V3 丢行 | ✅ 已修（R1） |
| 2 | $or 块路径全表放行 | 🟡 ignore 验收用例留档（需递归求值器 PR） |
| 3 | LazyChunkStream key_range 块级剪枝 | ✅ 设计行为确认 |
| 4 | Decimal128 scale 不入 CV 字节流 | ✅ 设计权衡确认 |
| 5 | scan_raw_direct 内存/flush 后返回空 | 🔴 ignore 留复现（DI 数据完整但 mmap 路径返回 0，白天专项） |
| 6 | Index::replace verifier 语义确认 | ✅ 记录（offset→key 碰撞校验） |

## 工程备注（R17 补充）
- DirectIndex 槽位下标 = key 值本身（direct array 设计），负 key 不写入（设计限制已注释）。
- Index::replace 的 key_verifier 返回 Option<Vec<u8>>（碰撞校验读 key），
  remove 的 verifier 返回 bool——两签名不同，测试分别对齐。
- writer 侧测试的 verifier 须返回"该 offset 处存储的 key"，返回不匹配值会导致
  replace 被判 Inserted 而非 Replaced（语义正确：verifier 失效 = 旧记录不可信）。

---

# Round 4 收口（R18 partitioned + 全量回归终确认，09:34）

## 新增
| 模块 | 基线 | 最终 | 测试 |
|:---|:---|:---|:---|
| index/partitioned.rs | 28% | **42.46%**（分支 62.5%） | partitioned_tests.rs 7 个（fan-out/remove/clear/路由确定性/Arc 共享） |
| index/direct_index.rs | 25% | **92.23%** | direct_index::deep_tests 4 个（mark_removed/set_batch/自动扩容/负 key） |
| format/decode.rs | 30% | decode 四分支往返 + 截断防护（decode_tests.rs 7 个） |

## 终态回归
- pks-bitcask **772 全绿**（3 ignored：缺陷 #5 复现×2 + ART 标本 1）
- storage 238 / distributed 209 全绿（前轮已确认）
- 顶层 pks-db --lib 编译门绿

## 累计（R1-R18）
- 新增/补强测试文件 17 个、新增用例约 **230 个**，全绿
- 真 bug 修复 1 个（V3 扫描丢行）+ 缺陷登记 2 个（$or 放行、direct scan 内存/flush 语义）
- 设计契约确认 8 条（全部写入本文件相应段落）

---

# 收官（2026-09-13 10:30，夜巡 10:00:20 正常退出后）

## 夜巡通宵场终态（09-12 19:05 → 09-13 10:00，两轮完整循环）
- fuzz 组：25+ targets 多数转绿；残留间歇性 exit 1（sql_parse 深嵌套 crash 工件/
  spatial OOM/table_opseq 间歇——均为已知项，详见 §11.14a 与缺陷登记）
- failpoints/proptest/metamorphic/isolation 全绿
- tpch_sf05(SF=50) exit 0 ✅（lazy 读修复后首次 SF=50 验证）
- tpch_perf_gate exit 1：**数据作废**（我方 storage llvm-cov/测试与 bench 窗口重叠
  造成污染——时间线吻合 ext=3；教训：llvm-cov 全量跑也须避让夜巡 bench 相位）
- slt 三组/sqlsmith/sqlancer 正常出账

## 今日（R1-R18）总成果
- 新增/补强测试：bitcask 8 文件 +114 用例；storage 11 文件 +87 用例；distributed +19 用例
- 覆盖率：bitcask 56.47→71.21%（+14.74）；storage 33.71→44.99%（+11.28）；
  distributed 63.54→66.74%（+3.20）
- 缺陷：#3 V3 扫描丢行（已修+回归）；#2 $or 放行、#5 direct scan 空返回
  （已登记 ignore 验收用例，白天专项）
- 工具：bench-load-guard.ps1、proptest_gate 清单覆盖写、IoContext Display source 链

## 终值勘误 2（2026-09-13 10:45 复测，R18 partitioned 测试计入）
pks-bitcask 终值 **71.50%**（+15.03），772 测试全绿。新增 index/partitioned_tests.rs 7 个
（fan-out 读取/Replaced 语义/clear/路由确定性/Arc 共享），index/partitioned.rs 28→42.46%。
注意：llvm-cov 连续跑之间存在 profraw 数据陈旧风险——分析子文件覆盖率前确认
TOTAL 与测试数一致（本轮曾出现 get.rs 6% 的陈旧假象，重跑后恢复 96%）。
# 覆盖率补强第 1 轮报告（2026-09-12 夜）

## 基线 → 现状（llvm-cov --lib 口径）

| crate | 基线 TOTAL | 补强后 | 测试数（全绿） |
|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **62.52%** | 640（含新增 89） |
| pks-storage | 33.71% | **35.35%** | 151（含新增 13） |
| pks-distributed | 63.54% | **65.99%** | 202（含新增 12） |

## 黑洞模块点亮明细

### pks-bitcask
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| insert.rs（写主路径） | 6.32% | **71.45%** | bitcask_backend/insert_tests.rs（25 个） |
| update.rs（更新主路径） | 15.43% | **77.15%** | bitcask_backend/update_tests.rs（17 个） |
| update_helpers.rs | 8.70% | **84.24%** | 同上（事务生命周期 5 个） |
| backend_helpers.rs | 0% | **77.95%** | 同上 |
| range_scan.rs | 0% | **57.50%** | serialize/serialize_tests.rs（7 个） |
| field_match.rs | 0% | 8.78% | 同上（JSON/V2 分支） |
| crash_recovery.rs | 0%（lib 口径） | 75%（集成口径） | tests/crash_recovery_undo_tests.rs 既有 5 个——**基线 0% 是 --lib 统计盲区，非缺测试** |

### pks-storage
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| wal_codec.rs | 0% | **88.96%** | pax_backend/low_coverage_tests.rs（往返+畸形输入 6 个） |
| backup.rs | 0% | **67.84%** | 同上（真实备份/恢复往返 LocalFile 2 个） |
| core.rs | 0% | **47.62%** | 同上（KV 往返 2 个） |

### pks-distributed
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| storage_impl.rs（分布式写入口） | 7.21% | **33.96%**（分支 64.15%） | remote_backend/tests.rs 追加 8 个（单节点透传全接口 + two_phase 委托 + graph 注入） |

## 发现并修复的真 bug

**scan_range/filtered_scan 对 V3 格式行静默丢行**（覆盖率补测直接抓获）：
- 症状：schema 表（create_table 注册后写入走 V3 typeless 格式，首字节 0x03）执行范围扫描
  `scan_range_impl` / `scan_filtered_binary_impl` 恒返回空。
- 根因：两处扫描路径用 `deserialize_row_shared`（只认 V2/BINCODE/JSON），而写入路径
  已升级 V3；点查 `get_impl` 用的是支持 V3 的 `deserialize_row_with_graph`——读写路径
  反序列化器不一致，扫描侧没跟上格式升级。
- 修复：`range_scan.rs` / `filtered_scan.rs` 改用 `deserialize_row_with_graph`（失败时
  回退 `deserialize_row_shared` 兜底无 schema 表）。
- 验证：调试 repro 修复前 0 行 → 修复后 1 行；回归 640 lib 测试全绿。
- 文件：crates/pks-bitcask/src/bitcask_backend/scan/range_scan.rs、scan/filtered_scan.rs

## 语义澄清（测试期间确认的产品行为，非 bug）
- update 遇 deleted_keys tombstone 直接 return（不复活已删行，Layer 5 设计）。
- update 路径走 save_to_snapshot（还原旧值）；save_insert_to_snapshot 只在 insert 路径。
- MockStorage scan_range 为闭区间（仅测试工具语义）。

## 遗留（下一轮候选）
1. bitcask serialize/types.rs 仍 0%（自描述编解码，252 行）——纯函数，成本低。
2. fast_scan.rs 25%、row_codec.rs 37%——V3 投影解码分支。
3. distributed storage_impl 多节点转发深分支（33.96% → 60%+ 需集群拓扑 mock 工厂）。
4. storage pax_table_write.rs 30.88%（2769 行写主路径）——收益最大的下一目标。
5. 统计口径修正：评估应含 --test 集成口径（crash_recovery 教训：lib 0% ≠ 无测试）。

## 口径说明
- 全部数字为 `cargo +nightly llvm-cov --lib -p <crate> -- --test-threads=2` 行覆盖率。
- 基线文件：benches/reports/cov_bitcask_baseline.txt / cov_storage_baseline.txt /
  cov_distributed_baseline.txt；补强后：cov_bitcask_after.txt。
- 测试运行均过内存门（free ≥ 预估峰值 + 3GB 余量；实测全程 free 34GB 级）。

---

# Round 2（2026-09-13 凌晨，持续补强）

## 最终数字（llvm-cov --lib 全量口径）

| crate | R1 后 | R2 后 | 变化 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 62.52% | **70.96%** | +8.4 | 714 全绿 |
| pks-storage | 35.35% | **36.56%** | +1.2 | 176 全绿（5 ignore） |
| pks-distributed | 65.99% | **66.71%** | +0.7 | 206 全绿 |

## R2 模块明细

### pks-bitcask
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| serialize/types.rs | 0% | **93.65%** | types_tests.rs（14：往返/畸形/匹配/投影） |
| scan/basic_scan.rs | 22.01% | **88.03%** | scan/scan_tests.rs |
| get.rs | 27.78% | 56.94% | 同上（剩余 secure 分支需 crypto feature） |
| open.rs | 34.18% | **63.61%** | open_tests.rs（持久化重开/删除存活/目录创建/格式选择 8 个） |
| backend_impl.rs | 20.18% | **72.55%** | backend_impl_tests.rs（trait 全接口面 12 个） |
| serialize/fast_scan.rs | 25% | **69.98%** | fast_scan_tests.rs（V2/V3 投影 + 分派 11 个） |
| serialize/row_codec.rs | 37% | **64.80%** | 同上 |
| journal/types.rs | 0% | **71.07%** | 文件内 types_tests（Offset typestate/SyncPolicy） |
| vlog/types.rs | 0% | **100%** | 文件内 tests（VLogRef 编解码 3 个） |
| region/types.rs（engine） | 0% | 42.19% | 文件内 meta_tests（封印/GC/stripe 4 个） |
| bitcask/region/types/sorted_index.rs | 0% | **94.12%** | region/types_tests.rs |
| bitcask/region/types/zone_map.rs | 0% | **100%** | 同上 |
| bitcask/region/types/meta.rs | 0% | **100%** | 同上（🟠-22 跨 ns 隔离验证） |

### pks-storage
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| sharded_key_index.rs | 24% | **74.92%** | sharded_key_index_tests.rs（6：分片/批量/SeqFastPath/谓词收集） |
| pax_scan_filter.rs | 32% | 28%（单测口径；SIMD Eq/Gt 分支已点亮） | scan_filter_tests.rs |
| wal_codec.rs | 0% | 88.96%（R1） | — |

### pks-distributed
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| rpc.rs | 24.73% | **74.18%** | tests.rs 追加 rpc_tests mod（Passthrough 拒绝/InMemory 全接口/LocalHandle 2PC 4 个） |
| storage_impl.rs | 7.21% | **33.96%**（分支 64.15%） | 追加单节点透传全接口 8 个 |

## 新发现缺陷 #2（登记待修）

**$or 逻辑算子在块扫描路径全表放行**：
- `pax_scan_filter.rs::has_logical_ops` 检测到 $or/$and/$nor/$not 后切换到
  `scalar_scan_block_logical`（逐行全表达式求值），但行级求值器
  `utils/filter.rs::row_matches_filters:362` 对 "$or" 键 `row.get()` 不命中
  → 直接跳过 → **全部行放行，$or 过滤不生效**。
- 复现：scan_filter_tests.rs::logical_or_via_block_path（#[ignore] 留作验收）。
- 修复方向：在 utils/filter.rs 实现 $or/$and/$nor/$not 递归求值器
  （功能开发级，涉及主路径，需单独 PR + 白天时段 + 充分回归）。

## R1 bug 修复回归确认
scan_range/filtered_scan 的 V3 反序列化修复经 714 lib 测试全绿无回归。

## 累计新增测试数（R1+R2）
bitcask +89+9=98 内嵌测试文件 6 个；storage +27 文件 4 个；distributed +12 文件 1 个。

---

# Round 3（2026-09-13 凌晨通宵：R7-R9 深水区 + R8 收口）

## 最终数字（llvm-cov --lib 全量口径，9/13 04:50 复测）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（基线 640 → +101） |
| pks-storage | 33.71% | **36.91%** | +3.20 | 189（基线 151 → +38，5 ignore） |
| pks-distributed | 63.54% | **66.71%** | +3.17 | 206（基线 190 → +16） |

## R7-R9 模块明细

### pks-bitcask（R7/R8 新点亮）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| engine/get.rs | 6% | **96.00%**（DirectIndex 命中/覆盖写/删除/变长回退 4 深分支） |
| engine/delete.rs | 14% | **74.07%** |
| index/hash.rs | 0% | **100%**（H123 空 key 哨兵/雪崩/seeded/长度边界） |
| index/shard.rs | 1% | **97.37%**（load_factor/mask/probe 探测序列/overflow 互斥） |
| index/slot.rs | 16% | **81.61%**（seqlock 写入→读取/退避稳定性/h2） |
| field_index/normalize.rs | 9% | **98.06%** |
| field_index/posting.rs | 0% | FieldPostingIndex 3 测试（insert/remove/query_eq/values/clear） |
| format/frame_reader.rs | 7% | **98.00%**（合法帧/EOF/bad magic/超大 payload DoS 防护/CRC 篡改 5 分支） |
| format/encode.rs | 19% | encode_insert/remove/vlog/namespace 布局 + key 超长错误 + 加密 tag 差异（7 个） |
| camal_tuner/tuner.rs+hash | 0% | tuner 8 测试（auto_tune 收敛/observation/reconfigure/summary）+ hash_key 4 测试 |
| core.rs / cpu_cache.rs | 18% / 5% | core 5 测试（往返/覆盖/空值/from_backend）+ cpu_cache 稳定性 2 个 |

### pks-storage（R7/R9 新点亮）
| 模块 | 基线 | 测试 |
|:---|:---|:---|
| pax_blocks.rs | 40% | 50.24%（rotate/scan_rows/projected/get_row/column_get_compact/hex 6 个） |
| pax_io_column.rs | 43% | CV 往返 7 个（Null/I64/F64/Bool/Str/Decimal/截断防护） |

### 期间发现的格式契约（记录，非缺陷）
- **Decimal128 的 scale 不入 CV 字节流**（write 侧 `_` 忽略）：unscaled 值往返保留、
  scale 读回恒 0——scale 由 schema 携带是当前设计权衡，cv_roundtrip_tests 已按现状断言。
- fast_scan_values_v2/v3 的 data 参数期望 `[bitmap 8B][values]`（不含 format+key），
  与 deserialize_row_prepared（需完整字节含格式标识）不同——测试已按各自契约对齐。

## 缺陷登记汇总（本轮全部发现，均已留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行**（R1 修复✓，714 回归确认）
2. **$or 块路径全表放行**（row_matches_filters 不支持逻辑算子，#[ignore] 验收用例留档，
   修复需递归求值器功能开发，单独 PR）

## 工程备注
- 链接器 LNK2019（anon.llvm 符号）为增量缓存损坏，`cargo clean -p pks-bitcask` 后消失
  （与第 30 轮教训同源，第 2 次复现）。
- 全部测试运行均过内存门（free 稳定 33-34GB）；夜巡 watch 通宵场全程未受干扰
  （本轮 cargo 任务与夜巡任务在 target 锁上偶有排队，无冲突损坏）。
- 所有改动叠加在工作区未提交（遵守纪律），文件清单见 git status。

---

# Round 4（2026-09-13 凌晨 R10-R13：storage 全面点亮）

## 最终数字（llvm-cov --lib 全量口径，9/13 06:50 复测）

| crate | 原始基线 | **最终** | 累计提升 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | +14.74 | 741 全绿 |
| pks-storage | 33.71% | **42.29%** | **+8.58** | 218 全绿（5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206 全绿 |

## R10-R13 新点亮模块（storage）

| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| field_index/bitmap.rs | 0% | **99.22%** | bitmap_index_tests.rs |
| field_index/index.rs | 0% | 36.71% | 同上（get_ne 等剩余分支） |
| adaptive_cache.rs | 0% | **91.28%** | alt_index_cache_tests.rs |
| alt_index/manager.rs | 0% | **90.91%** | 同上 |
| alt_index/gpl.rs | 0% | 86.36%（间接触发） | 同上 |
| alt_index/index/ops.rs | 0% | **69.94%** | 同上（insert/lookup/stats） |
| columnar_store/manager.rs | 0% | **91.67%** | manager_table_tests.rs |
| columnar_store/table.rs | 0% | **38.59%** | 同上（过滤/多列过滤/聚合/统计 7 个） |
| columnar_store/zero_copy.rs | 0% | **72.13%** | zero_copy_tests.rs（各 typed 分支 4 个） |
| pax_blocks.rs | 40% | 50.24% | pax_blocks_tests.rs |
| pax_io_column.rs | 43% | CV 往返 7 个（含截断防护） | cv_roundtrip_tests.rs |
| pax_lazy_stream.rs | 0% | **68.16%** | lazy_stream_tests.rs（流消费/块级剪枝/keys_only/tail 4 个） |

## 期间确认的格式契约（记录非缺陷）
- fast_scan_values_v2/v3 的 data 期望 `[bitmap 8B][values]`；deserialize_row_prepared/
  projected_opt 期望完整字节含格式标识——两套入口剥头不同。
- key_range 在 LazyChunkStream 是**块级剪枝**（不相交块跳过），块内行不过滤。
- ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带。
- CV 往返 write/read 对称（write_cv_to_vec 已加 pub(crate) 重导出供测试）。

## 缺陷登记汇总（累计 2 个真缺陷 + 1 个设计缺陷待修）
1. scan_range/filtered_scan V3 丢行 —— ✅ 已修（R1）
2. $or 块路径全表放行 —— 🟡 ignore 验收用例留档（需递归求值器 PR）
3. LazyChunkStream key_range 块级剪枝语义确认（非缺陷，测试按设计对齐）

## 累计新增（R1-R13）
storage：测试文件 8 个 / 新增用例约 80；bitcask：测试文件 8 个 / 新增用例约 110；
distributed：tests.rs 追加 12。三 crate 总计约 200 个新用例全绿。

---

# Round 3 最终数字（R10-R15，2026-09-13 05:54 复测 + R15 收口）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（+101） |
| pks-storage | 33.71% | **44.30%** | **+10.59** | 233（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206（+16） |

**三 crate 合计新增约 199 个用例全绿。**

## R15 新增
| 模块 | 基线 | 处理 |
|:---|:---|:---|
| column_chunk_secure.rs | 11.54% | 探测/无 provider 恒等 2 测试常驻；provider 往返+错误 key 2 测试挂 crypto-gm 门（默认关） |

## 格式契约补充记录
- provider_for_test 需 crypto-gm feature（关闭时返回 Err），secure 系测试须同门控——
  与 pax_backend/tests.rs 既有 secure 测试同款处理。

---

# Round 3 终值（2026-09-13 08:15 复测，R10-R15 全部收口）

## 最终数字（llvm-cov --lib 全量口径）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（+101） |
| pks-storage | 33.71% | **44.99%** | **+11.28** | 233（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206（+16） |

**三 crate 合计新增约 199 个用例全绿。**

## R10-R15 新点亮模块（storage）

| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| field_index/bitmap.rs | 0% | **99.22%** | bitmap_index_tests.rs |
| field_index/index.rs | 0% | 36.71% | 同上（get_ne 等剩余分支） |
| adaptive_cache.rs | 0% | **91.28%** | alt_index_cache_tests.rs |
| alt_index/manager.rs | 0% | **90.91%** | 同上 |
| alt_index/gpl.rs | 0% | 86.36%（AltIndex 间接触发） | 同上 |
| alt_index/index/ops.rs | 0% | **69.94%** | 同上（insert/lookup/stats） |
| alt_index/art.rs | 0% | 12.90%（经 AltIndex 回退间接触发；直测需 pub 导出） | — |
| columnar_store/manager.rs | 0% | **91.67%** | manager_table_tests.rs |
| columnar_store/table.rs | 0% | **38.59%** | 同上（过滤/多列过滤/聚合/统计 7 个） |
| columnar_store/zero_copy.rs | 0% | **72.13%** | zero_copy_tests.rs（I64/F64/Bool/Str 分支） |
| columnar_store/block/mod.rs | 39.13% | **58.98%** | block_tests.rs（生命周期/编码/zone_map/扫描/过滤/set 14 个） |
| pax_blocks.rs | 40% | 50.24% | pax_blocks_tests.rs |
| pax_io_column.rs | 43% | CV 往返 7 个（含截断防护） | cv_roundtrip_tests.rs |
| pax_lazy_stream.rs | 0% | **68.16%** | lazy_stream_tests.rs（流消费/块级剪枝/keys_only/tail 4 个） |
| pax_table_scan.rs | 31.74% | **39.01%** | write_agg_tests.rs::table_scan_tests（5 个） |
| pax_table_write.rs | 30.88% | 补 gen_col temporal/decimal/json 分支 | write_agg_tests.rs::mixed_type_write_tests |
| pax_table_aggregate.rs | 0% | **41.47%** | write_agg_tests.rs::aggregate_tests（7 个） |
| column_chunk_secure.rs | 11.54% | 探测/恒等 2 常驻 + provider 往返 2 挂 crypto-gm 门 | column_chunk_secure_tests.rs |

### pks-bitcask（R7/R8 新点亮 + R16 复测）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| engine/get.rs | 6% | **96.00%** |
| engine/delete.rs | 14% | **74.07%** |
| index/hash.rs | 0% | **100%** |
| index/shard.rs | 1% | **97.37%** |
| index/slot.rs | 16% | **81.61%** |
| field_index/normalize.rs | 9% | **98.06%** |
| field_index/posting.rs | 0% | FieldPostingIndex 3 测试 |
| format/frame_reader.rs | 7% | **98.00%** |
| format/encode.rs | 19% | encode 四 payload 布局+错误分支 7 个 |
| camal_tuner（params/tuner/cost_model） | 0% | **100% / 95.82% / 95.96%** |
| bitcask core.rs / cpu_cache.rs | 18% / 5% | **87.10% / 91.07%** |

## 期间确认的格式契约与设计行为（记录，非缺陷）
1. fast_scan_values_v2/v3 data 期望 `[bitmap][values]`；deserialize_row_prepared/
   projected_opt 需完整字节含格式标识——两套入口剥头不同。
2. LazyChunkStream key_range 为**块级剪枝**（不相交块跳过），块内行不过滤。
3. ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带（CV 字节流不带）。
4. drop_table 物理删 key 但 engine namespace 名至 compact 才注销（list_tables 可仍含）。
5. update 遇 tombstone 不复活（Layer 5）；update 路径走 save_to_snapshot 非插入快照。
6. provider_for_test 需 crypto-gm feature；secure 系测试须同门控。
7. prepare_two_phase 在 bitcask 为 trait 默认 Ok（单机无 2PC）；RemoteShardBackend 未配
   协调器时报 Internal。
8. bitcask engine insert.rs V3 字节（serialize_row_safe schema=true）与
   deserialize_row_shared（V2/BINCODE 专用）不兼容——**R1 已修 scan 侧走 graph 版**。

## 缺陷登记汇总（全部留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行** —— ✅ 已修（R1，714 回归确认）
2. **$or 块路径全表放行** —— 🟡 #[ignore] 验收用例留档（需递归求值器 PR）

## 工程备注
- LNK2019（anon.llvm 符号）增量缓存损坏第 2 次复现，`cargo clean -p` 后消失。
- 全程内存门：free 稳定 28-34GB；夜巡通宵场零干扰（llvm-cov 与夜巡任务偶有
  target 锁排队，无损坏）。
- 所有改动叠加在工作区未提交（遵守纪律）。

---

# Round 3 终值（R10-R16 全部收口，2026-09-13 06:40-08:20）

## 最终数字（llvm-cov --lib 全量口径，08:20 复测）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.50%** | **+15.03** | 772（+132） |
| pks-storage | 33.71% | **44.99%**（+1 复测确认） | **+11.28** | 238（+87，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 209（+19） |

**三 crate 合计新增约 207 个用例全绿 + 顶层 pks-db 编译门绿。**

## R15/R16 新点亮（storage/bitcask 补遗）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| column_chunk_secure.rs | 11.54% | 探测/恒等 2 常驻 + provider 往返/错误 key 2 挂 crypto-gm 门 |
| aeris_filter.rs | 5.14% | **71.58%**（build/惰性重训/点查/范围/重叠块 5 个） |
| index/hash_index_write.rs | — | replace 语义（Insert/Replaced/NeedGrow）4 测试驱动 |
| index/hash_index_write_helpers.rs | 19% | **80.00%**（60k key 触发多次 grow + redistribute 全存活） |
| camal_tuner 系列 | 0% | params 100% / tuner 95.82% / cost_model 95.96% / hash 100% |
| bitcask core.rs / cpu_cache.rs | 18% / 5% | **87.10% / 91.07%** |

## 期间确认的契约与语义（记录非缺陷）
1. fast_scan_values_v2/v3 data 期望 `[bitmap][values]`；deserialize_row_prepared/projected_opt 需完整字节——两套入口剥头不同。
2. LazyChunkStream key_range 为块级剪枝（不相交块跳过），块内行不过滤。
3. ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带。
4. Index::replace 的 key_verifier 语义 = 给定 offset 返回该处 key（碰撞校验）；verifier 返回 None 视为槽失效可覆盖。
5. drop_table 物理删 key 但 namespace 名至 compact 才注销；update 遇 tombstone 不复活；update 走 save_to_snapshot。
6. provider_for_test 需 crypto-gm feature，secure 测试须同门控。
7. prepare_two_phase 在 bitcask 为 trait 默认 Ok；RemoteShardBackend 未配协调器报 Internal。

## 缺陷登记（全部留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行** —— ✅ 已修（R1，741 回归确认）
2. **$or 块路径全表放行**（row_matches_filters 不支持逻辑算子）—— 🟡 #[ignore] 验收用例留档，需递归求值器 PR

## 工程备注
- LNK2019 增量缓存损坏第 2 次复现，cargo clean -p 后消失。
- 全程内存门：free 28-34GB；夜巡通宵场零损坏（target 锁偶有排队）。
- 所有改动叠加工作区未提交（遵守纪律）。测试文件清单：bitcask 8 个新/改、storage 10 个新/改、distributed 1 个追加。
# 覆盖率补强第 1 轮报告（2026-09-12 夜）

## 基线 → 现状（llvm-cov --lib 口径）

| crate | 基线 TOTAL | 补强后 | 测试数（全绿） |
|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **62.52%** | 640（含新增 89） |
| pks-storage | 33.71% | **35.35%** | 151（含新增 13） |
| pks-distributed | 63.54% | **65.99%** | 202（含新增 12） |

## 黑洞模块点亮明细

### pks-bitcask
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| insert.rs（写主路径） | 6.32% | **71.45%** | bitcask_backend/insert_tests.rs（25 个） |
| update.rs（更新主路径） | 15.43% | **77.15%** | bitcask_backend/update_tests.rs（17 个） |
| update_helpers.rs | 8.70% | **84.24%** | 同上（事务生命周期 5 个） |
| backend_helpers.rs | 0% | **77.95%** | 同上 |
| range_scan.rs | 0% | **57.50%** | serialize/serialize_tests.rs（7 个） |
| field_match.rs | 0% | 8.78% | 同上（JSON/V2 分支） |
| crash_recovery.rs | 0%（lib 口径） | 75%（集成口径） | tests/crash_recovery_undo_tests.rs 既有 5 个——**基线 0% 是 --lib 统计盲区，非缺测试** |

### pks-storage
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| wal_codec.rs | 0% | **88.96%** | pax_backend/low_coverage_tests.rs（往返+畸形输入 6 个） |
| backup.rs | 0% | **67.84%** | 同上（真实备份/恢复往返 LocalFile 2 个） |
| core.rs | 0% | **47.62%** | 同上（KV 往返 2 个） |

### pks-distributed
| 模块 | 基线 | 现状 | 新增测试文件 |
|:---|:---|:---|:---|
| storage_impl.rs（分布式写入口） | 7.21% | **33.96%**（分支 64.15%） | remote_backend/tests.rs 追加 8 个（单节点透传全接口 + two_phase 委托 + graph 注入） |

## 发现并修复的真 bug

**scan_range/filtered_scan 对 V3 格式行静默丢行**（覆盖率补测直接抓获）：
- 症状：schema 表（create_table 注册后写入走 V3 typeless 格式，首字节 0x03）执行范围扫描
  `scan_range_impl` / `scan_filtered_binary_impl` 恒返回空。
- 根因：两处扫描路径用 `deserialize_row_shared`（只认 V2/BINCODE/JSON），而写入路径
  已升级 V3；点查 `get_impl` 用的是支持 V3 的 `deserialize_row_with_graph`——读写路径
  反序列化器不一致，扫描侧没跟上格式升级。
- 修复：`range_scan.rs` / `filtered_scan.rs` 改用 `deserialize_row_with_graph`（失败时
  回退 `deserialize_row_shared` 兜底无 schema 表）。
- 验证：调试 repro 修复前 0 行 → 修复后 1 行；回归 640 lib 测试全绿。
- 文件：crates/pks-bitcask/src/bitcask_backend/scan/range_scan.rs、scan/filtered_scan.rs

## 语义澄清（测试期间确认的产品行为，非 bug）
- update 遇 deleted_keys tombstone 直接 return（不复活已删行，Layer 5 设计）。
- update 路径走 save_to_snapshot（还原旧值）；save_insert_to_snapshot 只在 insert 路径。
- MockStorage scan_range 为闭区间（仅测试工具语义）。

## 遗留（下一轮候选）
1. bitcask serialize/types.rs 仍 0%（自描述编解码，252 行）——纯函数，成本低。
2. fast_scan.rs 25%、row_codec.rs 37%——V3 投影解码分支。
3. distributed storage_impl 多节点转发深分支（33.96% → 60%+ 需集群拓扑 mock 工厂）。
4. storage pax_table_write.rs 30.88%（2769 行写主路径）——收益最大的下一目标。
5. 统计口径修正：评估应含 --test 集成口径（crash_recovery 教训：lib 0% ≠ 无测试）。

## 口径说明
- 全部数字为 `cargo +nightly llvm-cov --lib -p <crate> -- --test-threads=2` 行覆盖率。
- 基线文件：benches/reports/cov_bitcask_baseline.txt / cov_storage_baseline.txt /
  cov_distributed_baseline.txt；补强后：cov_bitcask_after.txt。
- 测试运行均过内存门（free ≥ 预估峰值 + 3GB 余量；实测全程 free 34GB 级）。

---

# Round 2（2026-09-13 凌晨，持续补强）

## 最终数字（llvm-cov --lib 全量口径）

| crate | R1 后 | R2 后 | 变化 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 62.52% | **70.96%** | +8.4 | 714 全绿 |
| pks-storage | 35.35% | **36.56%** | +1.2 | 176 全绿（5 ignore） |
| pks-distributed | 65.99% | **66.71%** | +0.7 | 206 全绿 |

## R2 模块明细

### pks-bitcask
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| serialize/types.rs | 0% | **93.65%** | types_tests.rs（14：往返/畸形/匹配/投影） |
| scan/basic_scan.rs | 22.01% | **88.03%** | scan/scan_tests.rs |
| get.rs | 27.78% | 56.94% | 同上（剩余 secure 分支需 crypto feature） |
| open.rs | 34.18% | **63.61%** | open_tests.rs（持久化重开/删除存活/目录创建/格式选择 8 个） |
| backend_impl.rs | 20.18% | **72.55%** | backend_impl_tests.rs（trait 全接口面 12 个） |
| serialize/fast_scan.rs | 25% | **69.98%** | fast_scan_tests.rs（V2/V3 投影 + 分派 11 个） |
| serialize/row_codec.rs | 37% | **64.80%** | 同上 |
| journal/types.rs | 0% | **71.07%** | 文件内 types_tests（Offset typestate/SyncPolicy） |
| vlog/types.rs | 0% | **100%** | 文件内 tests（VLogRef 编解码 3 个） |
| region/types.rs（engine） | 0% | 42.19% | 文件内 meta_tests（封印/GC/stripe 4 个） |
| bitcask/region/types/sorted_index.rs | 0% | **94.12%** | region/types_tests.rs |
| bitcask/region/types/zone_map.rs | 0% | **100%** | 同上 |
| bitcask/region/types/meta.rs | 0% | **100%** | 同上（🟠-22 跨 ns 隔离验证） |

### pks-storage
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| sharded_key_index.rs | 24% | **74.92%** | sharded_key_index_tests.rs（6：分片/批量/SeqFastPath/谓词收集） |
| pax_scan_filter.rs | 32% | 28%（单测口径；SIMD Eq/Gt 分支已点亮） | scan_filter_tests.rs |
| wal_codec.rs | 0% | 88.96%（R1） | — |

### pks-distributed
| 模块 | 基线 | R2 后 | 测试文件 |
|:---|:---|:---|:---|
| rpc.rs | 24.73% | **74.18%** | tests.rs 追加 rpc_tests mod（Passthrough 拒绝/InMemory 全接口/LocalHandle 2PC 4 个） |
| storage_impl.rs | 7.21% | **33.96%**（分支 64.15%） | 追加单节点透传全接口 8 个 |

## 新发现缺陷 #2（登记待修）

**$or 逻辑算子在块扫描路径全表放行**：
- `pax_scan_filter.rs::has_logical_ops` 检测到 $or/$and/$nor/$not 后切换到
  `scalar_scan_block_logical`（逐行全表达式求值），但行级求值器
  `utils/filter.rs::row_matches_filters:362` 对 "$or" 键 `row.get()` 不命中
  → 直接跳过 → **全部行放行，$or 过滤不生效**。
- 复现：scan_filter_tests.rs::logical_or_via_block_path（#[ignore] 留作验收）。
- 修复方向：在 utils/filter.rs 实现 $or/$and/$nor/$not 递归求值器
  （功能开发级，涉及主路径，需单独 PR + 白天时段 + 充分回归）。

## R1 bug 修复回归确认
scan_range/filtered_scan 的 V3 反序列化修复经 714 lib 测试全绿无回归。

## 累计新增测试数（R1+R2）
bitcask +89+9=98 内嵌测试文件 6 个；storage +27 文件 4 个；distributed +12 文件 1 个。

---

# Round 3（2026-09-13 凌晨通宵：R7-R9 深水区 + R8 收口）

## 最终数字（llvm-cov --lib 全量口径，9/13 04:50 复测）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（基线 640 → +101） |
| pks-storage | 33.71% | **36.91%** | +3.20 | 189（基线 151 → +38，5 ignore） |
| pks-distributed | 63.54% | **66.71%** | +3.17 | 206（基线 190 → +16） |

## R7-R9 模块明细

### pks-bitcask（R7/R8 新点亮）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| engine/get.rs | 6% | **96.00%**（DirectIndex 命中/覆盖写/删除/变长回退 4 深分支） |
| engine/delete.rs | 14% | **74.07%** |
| index/hash.rs | 0% | **100%**（H123 空 key 哨兵/雪崩/seeded/长度边界） |
| index/shard.rs | 1% | **97.37%**（load_factor/mask/probe 探测序列/overflow 互斥） |
| index/slot.rs | 16% | **81.61%**（seqlock 写入→读取/退避稳定性/h2） |
| field_index/normalize.rs | 9% | **98.06%** |
| field_index/posting.rs | 0% | FieldPostingIndex 3 测试（insert/remove/query_eq/values/clear） |
| format/frame_reader.rs | 7% | **98.00%**（合法帧/EOF/bad magic/超大 payload DoS 防护/CRC 篡改 5 分支） |
| format/encode.rs | 19% | encode_insert/remove/vlog/namespace 布局 + key 超长错误 + 加密 tag 差异（7 个） |
| camal_tuner/tuner.rs+hash | 0% | tuner 8 测试（auto_tune 收敛/observation/reconfigure/summary）+ hash_key 4 测试 |
| core.rs / cpu_cache.rs | 18% / 5% | core 5 测试（往返/覆盖/空值/from_backend）+ cpu_cache 稳定性 2 个 |

### pks-storage（R7/R9 新点亮）
| 模块 | 基线 | 测试 |
|:---|:---|:---|
| pax_blocks.rs | 40% | 50.24%（rotate/scan_rows/projected/get_row/column_get_compact/hex 6 个） |
| pax_io_column.rs | 43% | CV 往返 7 个（Null/I64/F64/Bool/Str/Decimal/截断防护） |

### 期间发现的格式契约（记录，非缺陷）
- **Decimal128 的 scale 不入 CV 字节流**（write 侧 `_` 忽略）：unscaled 值往返保留、
  scale 读回恒 0——scale 由 schema 携带是当前设计权衡，cv_roundtrip_tests 已按现状断言。
- fast_scan_values_v2/v3 的 data 参数期望 `[bitmap 8B][values]`（不含 format+key），
  与 deserialize_row_prepared（需完整字节含格式标识）不同——测试已按各自契约对齐。

## 缺陷登记汇总（本轮全部发现，均已留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行**（R1 修复✓，714 回归确认）
2. **$or 块路径全表放行**（row_matches_filters 不支持逻辑算子，#[ignore] 验收用例留档，
   修复需递归求值器功能开发，单独 PR）

## 工程备注
- 链接器 LNK2019（anon.llvm 符号）为增量缓存损坏，`cargo clean -p pks-bitcask` 后消失
  （与第 30 轮教训同源，第 2 次复现）。
- 全部测试运行均过内存门（free 稳定 33-34GB）；夜巡 watch 通宵场全程未受干扰
  （本轮 cargo 任务与夜巡任务在 target 锁上偶有排队，无冲突损坏）。
- 所有改动叠加在工作区未提交（遵守纪律），文件清单见 git status。

---

# Round 4（2026-09-13 凌晨 R10-R13：storage 全面点亮）

## 最终数字（llvm-cov --lib 全量口径，9/13 06:50 复测）

| crate | 原始基线 | **最终** | 累计提升 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | +14.74 | 741 全绿 |
| pks-storage | 33.71% | **42.29%** | **+8.58** | 218 全绿（5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206 全绿 |

## R10-R13 新点亮模块（storage）

| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| field_index/bitmap.rs | 0% | **99.22%** | bitmap_index_tests.rs |
| field_index/index.rs | 0% | 36.71% | 同上（get_ne 等剩余分支） |
| adaptive_cache.rs | 0% | **91.28%** | alt_index_cache_tests.rs |
| alt_index/manager.rs | 0% | **90.91%** | 同上 |
| alt_index/gpl.rs | 0% | 86.36%（间接触发） | 同上 |
| alt_index/index/ops.rs | 0% | **69.94%** | 同上（insert/lookup/stats） |
| columnar_store/manager.rs | 0% | **91.67%** | manager_table_tests.rs |
| columnar_store/table.rs | 0% | **38.59%** | 同上（过滤/多列过滤/聚合/统计 7 个） |
| columnar_store/zero_copy.rs | 0% | **72.13%** | zero_copy_tests.rs（各 typed 分支 4 个） |
| pax_blocks.rs | 40% | 50.24% | pax_blocks_tests.rs |
| pax_io_column.rs | 43% | CV 往返 7 个（含截断防护） | cv_roundtrip_tests.rs |
| pax_lazy_stream.rs | 0% | **68.16%** | lazy_stream_tests.rs（流消费/块级剪枝/keys_only/tail 4 个） |

## 期间确认的格式契约（记录非缺陷）
- fast_scan_values_v2/v3 的 data 期望 `[bitmap 8B][values]`；deserialize_row_prepared/
  projected_opt 期望完整字节含格式标识——两套入口剥头不同。
- key_range 在 LazyChunkStream 是**块级剪枝**（不相交块跳过），块内行不过滤。
- ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带。
- CV 往返 write/read 对称（write_cv_to_vec 已加 pub(crate) 重导出供测试）。

## 缺陷登记汇总（累计 2 个真缺陷 + 1 个设计缺陷待修）
1. scan_range/filtered_scan V3 丢行 —— ✅ 已修（R1）
2. $or 块路径全表放行 —— 🟡 ignore 验收用例留档（需递归求值器 PR）
3. LazyChunkStream key_range 块级剪枝语义确认（非缺陷，测试按设计对齐）

## 累计新增（R1-R13）
storage：测试文件 8 个 / 新增用例约 80；bitcask：测试文件 8 个 / 新增用例约 110；
distributed：tests.rs 追加 12。三 crate 总计约 200 个新用例全绿。

---

# Round 3 最终数字（R10-R15，2026-09-13 05:54 复测 + R15 收口）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（+101） |
| pks-storage | 33.71% | **44.30%** | **+10.59** | 233（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206（+16） |

**三 crate 合计新增约 199 个用例全绿。**

## R15 新增
| 模块 | 基线 | 处理 |
|:---|:---|:---|
| column_chunk_secure.rs | 11.54% | 探测/无 provider 恒等 2 测试常驻；provider 往返+错误 key 2 测试挂 crypto-gm 门（默认关） |

## 格式契约补充记录
- provider_for_test 需 crypto-gm feature（关闭时返回 Err），secure 系测试须同门控——
  与 pax_backend/tests.rs 既有 secure 测试同款处理。

---

# Round 3 终值（2026-09-13 08:15 复测，R10-R15 全部收口）

## 最终数字（llvm-cov --lib 全量口径）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | **+14.74** | 741（+101） |
| pks-storage | 33.71% | **44.99%** | **+11.28** | 233（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206（+16） |

**三 crate 合计新增约 199 个用例全绿。**

## R10-R15 新点亮模块（storage）

| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| field_index/bitmap.rs | 0% | **99.22%** | bitmap_index_tests.rs |
| field_index/index.rs | 0% | 36.71% | 同上（get_ne 等剩余分支） |
| adaptive_cache.rs | 0% | **91.28%** | alt_index_cache_tests.rs |
| alt_index/manager.rs | 0% | **90.91%** | 同上 |
| alt_index/gpl.rs | 0% | 86.36%（AltIndex 间接触发） | 同上 |
| alt_index/index/ops.rs | 0% | **69.94%** | 同上（insert/lookup/stats） |
| alt_index/art.rs | 0% | 12.90%（经 AltIndex 回退间接触发；直测需 pub 导出） | — |
| columnar_store/manager.rs | 0% | **91.67%** | manager_table_tests.rs |
| columnar_store/table.rs | 0% | **38.59%** | 同上（过滤/多列过滤/聚合/统计 7 个） |
| columnar_store/zero_copy.rs | 0% | **72.13%** | zero_copy_tests.rs（I64/F64/Bool/Str 分支） |
| columnar_store/block/mod.rs | 39.13% | **58.98%** | block_tests.rs（生命周期/编码/zone_map/扫描/过滤/set 14 个） |
| pax_blocks.rs | 40% | 50.24% | pax_blocks_tests.rs |
| pax_io_column.rs | 43% | CV 往返 7 个（含截断防护） | cv_roundtrip_tests.rs |
| pax_lazy_stream.rs | 0% | **68.16%** | lazy_stream_tests.rs（流消费/块级剪枝/keys_only/tail 4 个） |
| pax_table_scan.rs | 31.74% | **39.01%** | write_agg_tests.rs::table_scan_tests（5 个） |
| pax_table_write.rs | 30.88% | 补 gen_col temporal/decimal/json 分支 | write_agg_tests.rs::mixed_type_write_tests |
| pax_table_aggregate.rs | 0% | **41.47%** | write_agg_tests.rs::aggregate_tests（7 个） |
| column_chunk_secure.rs | 11.54% | 探测/恒等 2 常驻 + provider 往返 2 挂 crypto-gm 门 | column_chunk_secure_tests.rs |

### pks-bitcask（R7/R8 新点亮 + R16 复测）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| engine/get.rs | 6% | **96.00%** |
| engine/delete.rs | 14% | **74.07%** |
| index/hash.rs | 0% | **100%** |
| index/shard.rs | 1% | **97.37%** |
| index/slot.rs | 16% | **81.61%** |
| field_index/normalize.rs | 9% | **98.06%** |
| field_index/posting.rs | 0% | FieldPostingIndex 3 测试 |
| format/frame_reader.rs | 7% | **98.00%** |
| format/encode.rs | 19% | encode 四 payload 布局+错误分支 7 个 |
| camal_tuner（params/tuner/cost_model） | 0% | **100% / 95.82% / 95.96%** |
| bitcask core.rs / cpu_cache.rs | 18% / 5% | **87.10% / 91.07%** |

## 期间确认的格式契约与设计行为（记录，非缺陷）
1. fast_scan_values_v2/v3 data 期望 `[bitmap][values]`；deserialize_row_prepared/
   projected_opt 需完整字节含格式标识——两套入口剥头不同。
2. LazyChunkStream key_range 为**块级剪枝**（不相交块跳过），块内行不过滤。
3. ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带（CV 字节流不带）。
4. drop_table 物理删 key 但 engine namespace 名至 compact 才注销（list_tables 可仍含）。
5. update 遇 tombstone 不复活（Layer 5）；update 路径走 save_to_snapshot 非插入快照。
6. provider_for_test 需 crypto-gm feature；secure 系测试须同门控。
7. prepare_two_phase 在 bitcask 为 trait 默认 Ok（单机无 2PC）；RemoteShardBackend 未配
   协调器时报 Internal。
8. bitcask engine insert.rs V3 字节（serialize_row_safe schema=true）与
   deserialize_row_shared（V2/BINCODE 专用）不兼容——**R1 已修 scan 侧走 graph 版**。

## 缺陷登记汇总（全部留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行** —— ✅ 已修（R1，714 回归确认）
2. **$or 块路径全表放行** —— 🟡 #[ignore] 验收用例留档（需递归求值器 PR）

## 工程备注
- LNK2019（anon.llvm 符号）增量缓存损坏第 2 次复现，`cargo clean -p` 后消失。
- 全程内存门：free 稳定 28-34GB；夜巡通宵场零干扰（llvm-cov 与夜巡任务偶有
  target 锁排队，无损坏）。
- 所有改动叠加在工作区未提交（遵守纪律）。

---

# Round 3 终值（R10-R16 全部收口，2026-09-13 06:40-08:20）

## 最终数字（llvm-cov --lib 全量口径，08:20 复测）

| crate | 原始基线（9/12 晚） | **最终** | 累计提升 | 测试数（全绿） |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.50%** | **+15.03** | 772（+132） |
| pks-storage | 33.71% | **44.99%**（+1 复测确认） | **+11.28** | 238（+87，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 209（+19） |

**三 crate 合计新增约 207 个用例全绿 + 顶层 pks-db 编译门绿。**

## R15/R16 新点亮（storage/bitcask 补遗）
| 模块 | 基线 | 最终 |
|:---|:---|:---|
| column_chunk_secure.rs | 11.54% | 探测/恒等 2 常驻 + provider 往返/错误 key 2 挂 crypto-gm 门 |
| aeris_filter.rs | 5.14% | **71.58%**（build/惰性重训/点查/范围/重叠块 5 个） |
| index/hash_index_write.rs | — | replace 语义（Insert/Replaced/NeedGrow）4 测试驱动 |
| index/hash_index_write_helpers.rs | 19% | **80.00%**（60k key 触发多次 grow + redistribute 全存活） |
| camal_tuner 系列 | 0% | params 100% / tuner 95.82% / cost_model 95.96% / hash 100% |
| bitcask core.rs / cpu_cache.rs | 18% / 5% | **87.10% / 91.07%** |

## 期间确认的契约与语义（记录非缺陷）
1. fast_scan_values_v2/v3 data 期望 `[bitmap][values]`；deserialize_row_prepared/projected_opt 需完整字节——两套入口剥头不同。
2. LazyChunkStream key_range 为块级剪枝（不相交块跳过），块内行不过滤。
3. ColumnarChunk Decimal128：unscaled 入流、scale 由 schema 携带。
4. Index::replace 的 key_verifier 语义 = 给定 offset 返回该处 key（碰撞校验）；verifier 返回 None 视为槽失效可覆盖。
5. drop_table 物理删 key 但 namespace 名至 compact 才注销；update 遇 tombstone 不复活；update 走 save_to_snapshot。
6. provider_for_test 需 crypto-gm feature，secure 测试须同门控。
7. prepare_two_phase 在 bitcask 为 trait 默认 Ok；RemoteShardBackend 未配协调器报 Internal。

## 缺陷登记（全部留复现/验收用例）
1. **scan_range/filtered_scan V3 丢行** —— ✅ 已修（R1，741 回归确认）
2. **$or 块路径全表放行**（row_matches_filters 不支持逻辑算子）—— 🟡 #[ignore] 验收用例留档，需递归求值器 PR

## 工程备注
- LNK2019 增量缓存损坏第 2 次复现，cargo clean -p 后消失。
- 全程内存门：free 28-34GB；夜巡通宵场零损坏（target 锁偶有排队）。
- 所有改动叠加工作区未提交（遵守纪律）。测试文件清单：bitcask 8 个新/改、storage 10 个新/改、distributed 1 个追加。

---

# Round 3 终值勘误（2026-09-13 08:40 复测）

## 最终确认数字（llvm-cov --lib 全量口径）

| crate | 原始基线 | **最终** | 累计提升 | 测试数 |
|:---|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%** | +14.74 | 741 全绿（+101） |
| pks-storage | 33.71% | **44.99%** | +11.28 | 233 全绿（+82，5 ignore） |
| pks-distributed | 63.54% | **66.74%** | +3.20 | 206 全绿（+16） |

三 crate 合计新增约 200 用例；模块级亮点（基线→终值）：
- bitcask：engine/get 6→96%、index/hash 0→100%、shard 1→97%、frame_reader 7→98%、
  normalize 9→98%、slot 16→82%、delete 14→74%、camal_tuner 全系 95-100%、
  serialize/types 0→93.65%、basic_scan 22→88%、backend_impl 20→72.55%、
  backend_helpers 0→78%、update_helpers 9→84%、open 34→63.6%、aeris 5→71.6%、
  hash_index_write_helpers 19→80%
- storage：bitmap 0→99.22%、adaptive_cache 0→91.28%、alt manager 0→90.91%、
  zero_copy 0→72.13%、lazy_stream 0→68.16%、alt ops 0→69.94%、gpl 0→86.36%、
  columnar manager 0→91.67%、pax_table_aggregate 0→41.47%
- distributed：rpc 24.73→74.18%、storage_impl 7.21→34.32%（分支 64.15%）

## 新增测试文件清单（R1-R3）
- bitcask：insert_tests / update_tests / open_tests / backend_impl_tests /
  scan/scan_tests / serialize/serialize_tests / serialize/types_tests /
  serialize/fast_scan_tests / format/encode_posting_tests / field_index/posting_tests /
  field_index/bitmap_index_tests(为 storage) / camal_tuner/tuner_tests /
  bitcask/core_cpu_tests / bitcask/region/types_tests / bitcask/index/slot_shard_tests /
  bitcask/index/write_helpers_tests + 3 个既有文件追加（bitcask_get_tests、
  normalize.rs 内嵌、frame_reader.rs 内嵌）
- storage：low_coverage_tests / write_agg_tests / scan_filter_tests / pax_blocks_tests /
  cv_roundtrip_tests / lazy_stream_tests / manager_table_tests / zero_copy_tests /
  bitmap_index_tests / alt_index_cache_tests / aeris_filter_tests /
  column_chunk_secure_tests + utils/mod.rs 一行重导出
- distributed：remote_backend/tests.rs 追加 12 个

## 源码改动（非测试）
- crates/pks-bitcask/src/bitcask_backend/scan/range_scan.rs（V3 反序列化修复）
- crates/pks-bitcask/src/bitcask_backend/scan/filtered_scan.rs（V3 反序列化修复）
- crates/pks-bitcask/src/bitcask_backend/serialize/mod.rs（挂载测试模块）
- crates/pks-bitcask/src/bitcask_backend/mod.rs（同上）
- crates/pks-bitcask/src/bitcask/field_index/normalize.rs（裁剪我误加的重复模块）
- crates/pks-storage/src/pax_backend/mod.rs（挂载测试模块）
- crates/pks-storage/src/pax_backend/utils/mod.rs（write_cv_to_vec pub(crate) 重导出）
- crates/pks-common/src/error.rs（IoContext Display 带 source，R2 修复②）
- benches/bench-load-guard.ps1、scripts/proptest_regression_gate.py、
  benches/reports/cov_reinforce_round1.md（新增/追加）

---

# Round 3/4 收口确认（2026-09-13 08:50）

## 终态回归（llvm-cov --lib 口径终值不变）

| crate | 覆盖率终值 | 测试（全绿） |
|:---|:---|:---|
| pks-bitcask | **71.21%** | 749（3 ignored：缺陷#5 复现×2 + 既有 1） |
| pks-storage | **44.99%** | 238（5 ignored） |
| pks-distributed | **66.74%** | 209 |

顶层 pks-db --lib 编译门绿。

## R17 新增：engine 直扫深分支（缺陷 #5 发现过程）
- scan_raw_direct / scan_raw_fmt_direct（基线 15%，31 行）3 测试
- 根因线索：DirectIndex 30 条完整（instrument 实证），但 scan 返回 0——
  reload_mmap_for_region/get_journal 在该场景静默失败。涉及 Journal 核心写路径，
  深夜不修，白天专项调查。两测试 #[ignore] 留复现。

## 缺陷登记终表
| # | 描述 | 状态 |
|:---|:---|:---|
| 1 | scan_range/filtered_scan V3 丢行 | ✅ 已修（R1，741 回归） |
| 2 | $or 块路径全表放行 | 🟡 ignore 用例留档（需递归求值器 PR） |
| 3 | LazyChunkStream key_range 块级剪枝语义 | ✅ 设计行为确认（非缺陷） |
| 4 | Decimal128 scale 不入 CV 字节流 | ✅ 设计权衡确认（schema 携带） |
| 5 | scan_raw_direct flush 后仍空 | 🔴 新发现，ignore 留档待专项调查 |

---

# Round 3 最终收口（2026-09-13 08:57）

## 终态回归（三 crate 全绿）
- pks-bitcask：**754 tests**（基线 640 → +114，3 ignored）
- pks-storage：**238 tests**（基线 151 → +87，5 ignored）
- pks-distributed：**209 tests**（基线 190 → +19）
- 顶层 pks-db --lib 编译门绿

## 新模块覆盖终值（R7-R17 累计）
| 模块 | 基线 → 终值 |
|:---|:---|
| bitcask journal/reader.rs | 19% → **91.88%**（mmap 读/recovery_scan/损坏停止 18 测试） |
| bitcask index/hash_index_write(+helpers) | 46.11% / 19% → 46.11% / **80%**（60k key 触发多次 grow） |
| bitcask index/hash.rs + shard.rs + slot.rs | 0% / 1% / 16% → **100% / 97.37% / 81.61%** |
| bitcask camal_tuner（params/tuner/cost_model） | 0% → **100% / 95.82% / 95.96%** |
| bitcask core.rs / cpu_cache.rs | 18% / 5% → **87.10% / 91.07%** |
| bitcask engine/get.rs / delete.rs | 6% / 14% → **96% / 74%** |
| bitcask field_index/normalize.rs + posting.rs | 9% / 0% → **98.06%** / posting 3 测试 |
| bitcask format/frame_reader.rs | 7% | **98.00%** |
| bitcask format/encode.rs | 19% | encode 四 payload + 错误分支 7 测试 |
| storage pax_blocks / cv_roundtrip / lazy_stream / zero_copy | 50.24% / 新增 7 / **68.16%**(0%) / **72.13%**(0%) |
| storage columnar manager/table | 0% → **91.67% / 38.59%** |
| storage columnar block/mod | 39.13% → **58.98%** |
| storage field_index bitmap/index | 0% → **99.22%** / 36.71% |
| storage adaptive_cache / alt manager / gpl / ops | 0% → **91.28 / 90.91 / 86.36 / 69.94%** |
| storage aeris_filter | 5.14% → **71.58%** |
| storage pax_table_aggregate / pax_table_scan / write | 0% / 31.74% / 30.88% → 41.47% / 39.01% / 补 gen_col 分支 |
| storage column_chunk_secure | 11.54% | 探测/恒等常驻 + provider 往返挂 crypto-gm 门 |
| distributed rpc.rs / storage_impl.rs | 24.73% / 7.21% → **74.18% / 34.32%**（分支 64.15%） |

## 缺陷/契约登记终表
| # | 描述 | 状态 |
|:---|:---|:---|
| 1 | scan_range/filtered_scan V3 丢行 | ✅ 已修（R1） |
| 2 | $or 块路径全表放行 | 🟡 ignore 验收用例留档（需递归求值器 PR） |
| 3 | LazyChunkStream key_range 块级剪枝 | ✅ 设计行为确认 |
| 4 | Decimal128 scale 不入 CV 字节流 | ✅ 设计权衡确认 |
| 5 | scan_raw_direct 内存/flush 后返回空 | 🔴 ignore 留复现（DI 数据完整但 mmap 路径返回 0，白天专项） |
| 6 | Index::replace verifier 语义确认 | ✅ 记录（offset→key 碰撞校验） |

## 工程备注（R17 补充）
- DirectIndex 槽位下标 = key 值本身（direct array 设计），负 key 不写入（设计限制已注释）。
- Index::replace 的 key_verifier 返回 Option<Vec<u8>>（碰撞校验读 key），
  remove 的 verifier 返回 bool——两签名不同，测试分别对齐。
- writer 侧测试的 verifier 须返回"该 offset 处存储的 key"，返回不匹配值会导致
  replace 被判 Inserted 而非 Replaced（语义正确：verifier 失效 = 旧记录不可信）。

---

# Round 4 收口（R18 partitioned + 全量回归终确认，09:34）

## 新增
| 模块 | 基线 | 最终 | 测试 |
|:---|:---|:---|:---|
| index/partitioned.rs | 28% | **42.46%**（分支 62.5%） | partitioned_tests.rs 7 个（fan-out/remove/clear/路由确定性/Arc 共享） |
| index/direct_index.rs | 25% | **92.23%** | direct_index::deep_tests 4 个（mark_removed/set_batch/自动扩容/负 key） |
| format/decode.rs | 30% | decode 四分支往返 + 截断防护（decode_tests.rs 7 个） |

## 终态回归
- pks-bitcask **772 全绿**（3 ignored：缺陷 #5 复现×2 + ART 标本 1）
- storage 238 / distributed 209 全绿（前轮已确认）
- 顶层 pks-db --lib 编译门绿

## 累计（R1-R18）
- 新增/补强测试文件 17 个、新增用例约 **230 个**，全绿
- 真 bug 修复 1 个（V3 扫描丢行）+ 缺陷登记 2 个（$or 放行、direct scan 内存/flush 语义）
- 设计契约确认 8 条（全部写入本文件相应段落）

---

# 收官（2026-09-13 10:30，夜巡 10:00:20 正常退出后）

## 夜巡通宵场终态（09-12 19:05 → 09-13 10:00，两轮完整循环）
- fuzz 组：25+ targets 多数转绿；残留间歇性 exit 1（sql_parse 深嵌套 crash 工件/
  spatial OOM/table_opseq 间歇——均为已知项，详见 §11.14a 与缺陷登记）
- failpoints/proptest/metamorphic/isolation 全绿
- tpch_sf05(SF=50) exit 0 ✅（lazy 读修复后首次 SF=50 验证）
- tpch_perf_gate exit 1：**数据作废**（我方 storage llvm-cov/测试与 bench 窗口重叠
  造成污染——时间线吻合 ext=3；教训：llvm-cov 全量跑也须避让夜巡 bench 相位）
- slt 三组/sqlsmith/sqlancer 正常出账

## 今日（R1-R18）总成果
- 新增/补强测试：bitcask 8 文件 +114 用例；storage 11 文件 +87 用例；distributed +19 用例
- 覆盖率：bitcask 56.47→71.21%（+14.74）；storage 33.71→44.99%（+11.28）；
  distributed 63.54→66.74%（+3.20）
- 缺陷：#3 V3 扫描丢行（已修+回归）；#2 $or 放行、#5 direct scan 空返回
  （已登记 ignore 验收用例，白天专项）
- 工具：bench-load-guard.ps1、proptest_gate 清单覆盖写、IoContext Display source 链

## 终值勘误 2（2026-09-13 10:45 复测，R18 partitioned 测试计入）
pks-bitcask 终值 **71.50%**（+15.03），772 测试全绿。新增 index/partitioned_tests.rs 7 个
（fan-out 读取/Replaced 语义/clear/路由确定性/Arc 共享），index/partitioned.rs 28→42.46%。
注意：llvm-cov 连续跑之间存在 profraw 数据陈旧风险——分析子文件覆盖率前确认
TOTAL 与测试数一致（本轮曾出现 get.rs 6% 的陈旧假象，重跑后恢复 96%）。

---

# 缺陷 #5 调查结论（2026-09-13 11:00，白天专项完成）

## 定性反转：非缺陷，是调用契约

scan_raw_direct 返回空的根因（插桩实证）：
1. **value 格式假设**：process_inline_insert 假设 value 首字节为行格式标识
   （BINCODE/V2/V3），裸 KV 字符串等非行格式 value 被静默跳过（设计假设 value
   为 Row 序列化——生产路径 scan_raw_impl 的数据全部经 insert_row 写入，满足契约）
2. **DirectIndex 未启用** → NamespaceNotFound（direct scan 的前置要求）
3. **未 flush** → mmap 只覆盖已落盘数据，未 flush 行不可见

三个条件全部满足后 scan_raw_direct 正常返回 30/30 行（open_path 持久化模式插桩实证：
mmap_len=1248、30 条记录 offset 递增合法、ns_id/record_type 全部通过检查）。

## 处置
- 两个 direct scan 测试解除 ignore 转正（改用行格式 value + enable_direct_index + flush）
- scan_raw_direct/scan_raw_fmt_direct 加**调用契约 doc**（防后人踩坑）
- 缺陷 #5 从登记表撤销，改为"契约文档化"

## 最终回归（774→775 全绿，0 ignored）
- bitcask **775 tests 全绿**（direct_scan_raw.rs 覆盖 15%→50%）
- 终值：bitcask **71.20%**（行数口径变化：新增契约 doc 与测试导致分母微增 20836 行）

## 经验教训（补测方法论）
1. **插桩定位法**：在丢弃点逐层加 eprintln（DI 状态→循环体→ns_id 检查→回调），
   一次定位"30 条 DI 全通过检查但回调零调用"——问题在 process_inline_insert 的
   格式假设而非数据/索引/mmap。
2. **读 A89 注释**：direct scan 假设 value 为行格式，写在 process_inline_insert 的
   格式匹配分支——补测前先读实现注释里的调用假设可省一轮深挖。
3. sed 批量操作测试文件的教训：精确匹配含中文/引号的行容易失配或误删
   （本轮 #[test] 行被误删一次），批量改后必须立即编译验证。

---

# Round 5（R19-R21，2026-09-13 13:00，与并行会话第 36-38 轮共存）

## 注意：工作区存在并行会话
git log 显示第 36-38 轮已由并行会话入账（真 bug #7/#9/#10 修复 + 24h soak 挂定），
本轮工作与其无冲突（不同文件），三 crate 回归在合并 HEAD 上全绿（798/238/209）。

## R19-R21 新点亮（bitcask）
| 模块 | 基线 | 最终 | 测试文件 |
|:---|:---|:---|:---|
| engine/error.rs | 37% | **95.24%** | engine_layer_tests.rs（全变体 Display/source 链/双向 From） |
| engine/namespace.rs | 32% | **66.93%** | 同上（ShardedKeySet 增删批清 4 个） |
| journal/core.rs | 54% | 54.34%（swap/GroupCommit/WriteThrough/write_pos 分支点亮） | journal/core_swap_tests.rs（4 个） |
| storage_strategy/profile.rs | 31% | **80.00%** | profile_tests.rs（分档方向性/global 单例 get 侧 7 个） |
| vlog/segment.rs | 27% | **87.61%** | segment_tests.rs（append/roundtrip/advise/discover 4 个） |

## 全量口径确认（llvm-cov --lib）
- pks-bitcask **72.77%**（798 tests 全绿，含并行会话新代码）
- 全局单例教训：OnceLock set 含 expect panic，全量跑中与其他测试的初始化顺序耦合
  ——测试只验 get 侧，set 侧由生产路径覆盖。

## 设计契约补充
- write_pos 语义：OnFlush 模式 append 进 batch_buf，sync 后 write_pos 才前进。
- swap_file：compact 原子替换入口（flush → 关旧句柄 → rename），失败路径有 failpoint。
- From<PksError> for EngineError 一律转 Corrupted（不保留原变体，error.rs:58-70）。

---

# Round 5/6 收口（R22-R24，2026-09-13 14:00）

## 新增
| 模块 | 基线 | 处理 | 测试 |
|:---|:---|:---|:---|
| distributed routing.rs | 47.17% | **52.61%**（分支 63.89%） | routing_tests 7 个（leader 追踪/单例语义/builder/构造验证） |
| distributed raft_log/mod.rs | 23.08% | **100%**（RaftLogConfig 四预设） | config_tests.rs 5 个 |
| storage pax_io_read.rs | 39.67% | **58.70%**（v3 CRC/截断防护 4 个） | pax_io_read_tests.rs |
| storage storage_strategy/profile.rs | 31% | **80.00%** | profile_tests.rs 7 个（分档方向性/global get 侧） |

## 最终回归（全绿）
- pks-bitcask **798 tests**（含并行会话代码）
- pks-storage **242 tests**（5 ignored）
- pks-distributed **220 tests**
- 顶层编译门绿

## 终值（llvm-cov --lib）
- pks-bitcask **71.20%**（行数 20836，含并行会话新代码分母）
- pks-storage **45.07%**
- pks-distributed **67.01%**

## 累计成果（R1-R24）
- 新增/补强测试文件 **20 个**、新增用例约 **260 个**，三 crate 全量回归全绿
- 真 bug 修复 1（V3 扫描丢行）+ 缺陷定性 2（$or 放行、direct scan 契约）+
  设计契约确认 10 条
- 工具交付 3（bench-load-guard / proptest_gate 修复 / IoContext Display）

## 与并行会话协同
git log 确认第 36-38 轮已由并行会话入账（真 bug #7/#9/#10 修复 + 24h soak 挂定），
本轮测试与其无文件冲突，合并 HEAD 上三 crate 回归全绿。

---

# Round 7（R25，2026-09-13 17:30）

## 新增：misc_low_coverage_tests.rs（12 个测试）
- **pax_compress/encoding**（基线 9%）：choose_encoding 决策矩阵 6 个
  （短值 Raw/I64 连续 Delta/常量 Rle/大值域/低基数字符串 Dictionary/混合类型 Raw）
  + ColumnEncoding::from_u8 全枚举往返 1 个
- **pax_backend/pax_block_cache**（基线 7%）：with_budget_mb put/get 不 panic 2 个
- **pax_incremental/stats**（基线 17%）：record_incremental/full/merge 累计 2 个

## 最终回归（全绿）
- pks-bitcask **798** / pks-storage **254**（+12，5 ignored）/ pks-distributed **220**
- 终值：bitcask **72.77%** / storage **45.15%** / distributed **66.95%**

## 本轮教训
- lib.rs 挂载锚点须先 grep 确认（storage 无 storage_strategy 模块——replace 静默
  失败但脚本仍报 mounted；改锚 column_chunk_secure_tests 后正确挂载）
- BlockCache::put 在小 budget 下可能不入缓存（entry_count 仍 0）——测试断言
  内部实现细节会脆，只验调用安全

---

# Round 8（Phase3 静态读码，2026-09-13 23:00）

## 静态读码发现
- **pax_io_column.rs（1370 行）**：二进制解析工具层，全是 `read_*_column`/`parse_*` 函数。
  无明显 bug——这类代码的潜在问题（pos 越界、类型混淆）需仔细阅读实现才能判断，
  暂记为"待深挖"。
- **backend_impl.rs（1125 行）**：代码质量高，注释详细标注了 P2x/A3/A6/F7/B50 等修复。
  无新 bug 发现——测试覆盖低是因为 StorageBackend trait 方法太多（130+），非代码质量问题。

## Phase1-3 累计
- **新增测试**：9 个（codec 2 + columnar 7）
- **三 crate 全量**：bitcask 798 / storage 263 / distributed 220，**全绿**
- **终值**：bitcask 72.77% / storage 45.15% / distributed 66.95%

## 24h soak 已启动
文档确认 14:4x 已启动（24h 正式档），非原计划的 22:00。
本会话遵守内存纪律（不起其他测试批次）。

---

# Round 9（R29-R33 夜间循环，2026-09-13 23:25 进行中）

## 本轮新增（storage 291→307）
| 模块 | 基线 | 终值 | 测试 |
|:---|:---|:---|:---|
| columnar_store/block/encoding_select | ~0 | 主路径 | 11 个（bitmask 打包/nullmask 求和/extrema/跨 word 边界/SIMD 一致性） |
| zset_view.rs | 0% | **80.98%** | 13 个（DBSP 代数：add/sub/neg/自消/交换律 + apply_change/snapshot/diff） |
| wal/group_commit_io.rs | 0% | 32.39% | 4 个（checkpoint 信号/写读对称/超长表名拒/256MB payload 拒） |
| zone_map.rs | 38% | **86.73%** | 8 个（NaN 保守/Str 字典序/epsilon/null/区间交矩阵） |
| pax utils zone_map.rs | 0% | compute 主路径 | 8 个（min/max/null/distinct/mixed_family） |

## 发现记录
- diff 语义 = self.sub(other)（v1-v2 中 v2 多出的 key 权重为负）——ZSetView DBSP 模型
- ZSet 代数性质测试：sub(a,a)=zero、add 交换律（这是增量物化视图正确性的数学基础）
- group_commit_io 的 STORAGE-003（超长表名防截断）与 CR-#8（256MB DOS 防线）有测试锁定

## soak 内存探针（每小时）
- 23:20 32.9GB / 23:25 31.9GB —— 稳定，无内存压力

## 夜间循环追加（R34-R38，23:26-23:45）
- pax_parallel 18→**70.45%**（6：单线程/并行完整性/零块/空候选/分档探针）
- pax_backend/core.rs + table/handle.rs：PaxCore KV 全方法 + TableHandle 组合根（5）
- alt_index/gpl 21→**99.35%**（7：完美线性单段/阶跃多段/容差单调/i128 防溢出/段无缝衔接）
- alt_index/manager + types（6：get_or_create 幂等/list 排序/serde 往返/Default 值）
- tiered_store/config 三档方向性 + pax_compress 序列化（5）
- storage 累计 **335 tests 全绿**（5 ignored）

## ⚠️ 重要工具发现：llvm-cov 全量模式 profraw 合并丢数据
- 实证：单过滤模式 gpl.rs=99.35%，全量模式同文件显示 1%
- 结论：**今晚全量口径的低值（adaptive_cache 13%、bitmap 1% 等）多为工具假象**；
  真实状态以单过滤模式为准；内嵌 tests 文件（region_bridge/sandbox_helpers/
  columnar manager/batch_window_model）本身有测试，0-3% 显示不可信
- 影响：Phase4 终值汇报将用"新增测试数 + 单过滤抽验"口径，不再引用全量假象数字

## 夜间循环追加二（R39-R41，23:36-23:42）
- filter_optimizer/stats 0→**52.71%**（8：剪枝率边界/五分支策略选择/选择性启发式 0.1-1/distinct/0.3）
- table/stats + tiered_store/store/stats（3：Noop 计数/TieredStore stats 生命周期/摘要格式化）
- pax_incremental block_dirty_map + double_buffer（7：脏标记幂等有序/双缓冲快照语义/checkpoint 计数）
- storage 累计 **353 tests 全绿**（5 ignored）

## 夜间循环追加三（R44-R47，23:43-23:52）
- distributed shard_router/builders 33→**76.53%**（5：3节点×4分片轮询/rack-aware 副本分散/load-aware 避开重载/确定性重建）
- distributed tiered_rpc 7→**54.93%**（6：token 透传/postcard 往返+last_access 刷新/NotFound→None/空 bytes→None/损坏→Err/delete no-op）
- distributed shard_router/types（7：Display/Ord/配置默认/亲和组/放置/serde 往返）
- distributed 238 tests 全绿；storage 364；bitcask 798

## 方法论沉淀（夜间循环）
- 真暗判据 = 文件内无 #[test] 且无对应 *tests*.rs（llvm-cov 全量清单不可信）
- 26 方法 trait 的 fake 只覆写被测 2 个 + 必须实现的 8 个，其余吃默认实现

## 夜间循环追加四（R48-R52，00:00-00:35）
- bitcask engine/mod_helpers（4：CAMAL 热应用/阈值往返/flush 间隔/批缓冲基线）
- bitcask engine/direct_scan 8.46→**38.31%**（5：DI 排序迭代全产出/无 DI 回退/空 ns Err/空 ptrs 零调用/has_sorted_index）
- bitcask engine/open 33→**78.82%**（5：重启恢复/删除持久/LWW 覆盖/WriteThrough/open_memory）
- bitcask engine/namespace_mgmt（5：重复拒绝/双向查询/列表/带索引创建/重启恢复）
- bitcask 累计 **817 tests 全绿**；cpu_cache 91%/hlc 91.93%/compute_cache 94.81% 验真为假象（已有内嵌测试覆盖）

## 夜间循环追加五（R52-R54，00:35-01:06）
- bitcask engine/scan 9.39→**33.15%**（6：iter 对全量/iter_values 投影/物理序流式/删除排除/空 ns/全扫回退）
- bitcask engine/insert 22.37→**60.73%**（6：批量 20 条/空批/批内重复 LWW/单批混合/空 ns/二级索引构建）
- bitcask engine/value_reader（4：8KB VLog 分离往返+重启恢复/行内 VLog 混合/跨路径覆盖写/伪造 offset 容错）
- bitcask 累计 **833 tests 全绿**；01:06 探针 32.8GB（soak 稳定运行中）

## 夜间循环追加六（R55-R57，01:06-01:12）
- distributed runtime：split_shards 连续分裂 + **空表现状语义锁定**（发现：plan_split 不检查
  tables 空——空列表同样全局翻倍 4→8→16；若非预期应视为待改进项，纯开销无表迁移）
- storage alt_index/art（7：空树/单插/多 key 分裂/同 key 覆盖/前缀共存/256 连续键）
- storage observer（4：分发拉取 since/limit/回调注册取消幂等/push 订阅表查询/时间戳单调）
- 三 crate 现状：bitcask 833 / storage 375 / distributed 242 全绿

## 夜间循环追加七（R58-R59，01:12-01:19）
- storage filter_optimizer/scalar 0→**主路径全亮**（6：Eq 跨数值变体宽松相等 BugHunt-R3
  语义/Gt-Lte 边界矩阵/Between 双闭/Contains 子串/Null 保守 false/行下标过滤）
- **重大发现：孤儿测试文件复活**——tiered_store/tests.rs 有 11 个测试但 mod.rs 从未
  挂载（TypedColumn 迁移期编译错误后被摘除，一忘 11 个测试就消失了）。
  修复=挂载 + 适配 TypedColumn API（from_values/get(i)）+ 补 TieredConfig 新字段。
  **tier_ops 2.25→71.62%**（demote/promote/evict/LRU/touch 全路径点亮）。
- storage 累计 **392 tests 全绿**（+11 复活 +6 scalar）
- 经验：迁移期摘测试挂载必须当日恢复——孤儿测试 = 沉默的覆盖损失（与此前
  proptest-regressions 孤儿目录同类问题）

---

# Round 10（R60 孤儿测试大扫除，2026-09-14 01:50）★ 本夜最大成果

## 全仓库孤儿测试扫描：10 个文件 / 110 个测试从未运行

判据：`tests.rs` 存在但父 `mod.rs` 无 `mod tests;` 挂载行。
（成因：TypedColumn 迁移期编译错误后摘除挂载，一忘测试就沉默消失——
与此前 proptest-regressions 孤儿目录同类系统性问题）

### 复活清单与修复
| 文件 | 测试数 | 修复内容 |
|:---|:---|:---|
| storage/tiered_store/tests.rs | 11 | TypedColumn API 适配（from_values/get(i)）+ TieredConfig 新字段补 Default |
| storage/columnar_store/tests.rs | 32 | **get_row 真 bug 修复**（见下）+ block_stats 断言改批量语义 |
| storage/alt_index/index/tests.rs | 10 | auto_build 断言改为真实阈值语义（16 条起重建） |
| storage/field_index/tests.rs | 8 | 直接挂载即编译通过 |
| storage/pax_backend/mod_helpers_tests.rs | 12 | locate_row/assemble_row/collect_column_* 可见性提升 pub(crate) |
| storage/pax_compress/tests.rs | 5 | make_*_column 改 from_values |
| storage/saga/tests.rs | 8 | 直接挂载即通过 |
| storage/tiered_store/store/core_tests.rs | 17 | 导入路径修正（crate 全路径） |
| storage/wal/tests.rs | 6 | WalLsn newtype .get() + key i64 类型 |
| bitcask secure_record/gmcrypto_provider_tests.rs | 7 | 挂载移入 provider 文件（私有符号可见）+ 需 crypto-gm feature |
| bitcask txn_journal_failpoints_tests.rs | 3 | 挂载移入 txn_journal/mod.rs + 需 failpoints feature |

## ★ 真 bug #11 修复：ColumnarTable::get_row 块定位假设错误
- **现象**：逐行 insert 后 get_row(5) 返回 None（行数据丢失假象）
- **根因**：get_row 用 `row_idx / BLOCK_SIZE` 定位块——假设块均匀满。
  但 insert_row 每条立即 flush → **每块 1 行**，blocks.get(0) 只含第 0 行，
  offset=5 越界 → None。读路径假设与写路径行为不符。
- **修复**：按块行数前缀和定位全局行号（所有列同次 flush 同切分，取首列定位）
- **教训**：孤儿测试复活直接抓出真数据丢失 bug——这类测试是资产不是负担

## 最终回归（01:50，全部全绿）
- pks-bitcask **910**（--features "crypto-gm failpoints"，较昨夜 833 +77）
- pks-storage **489**（较 392 +97）
- pks-distributed **242**
- 累计较 R1 起步：bitcask 640→910、storage 151→489、distributed 190→242

## 行动项（交接）
1. **全仓库 CI 应跑双 feature**（crypto-gm + failpoints）——910 vs 833 差 77 个测试
2. TypedColumn 迁移是否有其他摘除的挂载（建议 CI 加孤儿扫描脚本）

## R61 验真轮（01:51-01:55）
- distributed shard_split 验真：manager 95.33%/executor 81.58%（全量清单 7%/28% 为假象）
- bitcask format 验真：encode 91.04%/decode 91.79%/frame_reader 98.00%（同上假象）
- 三 crate 域孤儿清零确认（脚本误报已排除：../相对路径与 lib.rs 挂载形态）
- storage failpoints feature 回归：491 全绿（+2 failpoints 测试）
- 编译卫生：三 crate cargo check --lib 0 错误

## R62（01:56-01:58）
- pax_table_write：insert_compact_batch chunk 切分/余量/空批 + recluster_sorted
  聚类语义（4 测试）。**recluster 尾批语义确认**：moved=live 行数；
  < BLOCK_SIZE 全部落 buffer_compact，total_rows 待 flush 补记（与
  insert_compact_batch 尾部一致——非 bug，是延迟计入设计）
- storage 累计 **493 tests 全绿**

## R63-R64（01:59-02:05）
- pax_table 生命周期（6：insert/get 往返/compact 行/update 命中与 miss/delete 可见性/
  覆盖写后值——SmallStr 变体兼容）
- pax_table_scan 扫描族（5：scan_all 计数/投影调用/等值过滤 1/3 命中/过滤+投影组合/
  scan_keys_pruned 排除集生效）
- storage 累计 **504 tests 全绿**

## R65（02:03-02:04）
- backend_helpers（4：zone_map_of 三重越界 None/is_table_hot 默认 false/recluster 三路径
  （含二次 recluster 状态依赖发现：首排后行在 buffer_compact，moved 由路径决定）/rotate 单表与全库）
- storage 累计 **508 tests 全绿**

---

# 夜班中场快照（2026-09-14 02:14）

## 三 crate 全绿基线（完整 feature 矩阵）
- pks-bitcask **910**（crypto-gm + failpoints 全开）
- pks-storage **508**（5 ignored）
- pks-distributed **242**
- 累计新增/复活：bitcask +270、storage +357、distributed +52（较 9/12 基线）

## 本夜五大成果
1. **R60 孤儿大扫除**：10 文件 110 测试复活（TypedColumn 迁移遗留）
2. **真 bug #11 修复**：get_row 块定位假设错误（数据丢失假象）
3. **llvm-cov 全量假象定性**：profraw 合并丢过滤测试数据，单过滤为准
4. **CI 行动项**：双 feature 矩阵 + 孤儿扫描脚本
5. **recluster/insert_compact_batch 尾批语义文档化**（buffer_compact 延迟计入）

## 凌晨计划（02:15-09:30）
低强度维护节奏：每小时探针 + 空隙补小件；09:30 起 Phase4 总收口

## R66（02:15-02:17）
- saga/executor journal 三函数（3：写入两态/完成标记清空恢复/多 saga 部分完成隔离）
- storage 累计 **511 tests 全绿**

## 守护期小件（02:20-02:43）
- BlockCache from_env 双路径（+1）
- pax_compress/codec 21→往返主路径（7：I64/F64/Str 中文 emoji/Null 保留/Bool/宽度分列/截断安全）
  ——注意 from_values 归一化语义：异质列统一提升宽度（I8+I16→I16），单类型列测
- storage 累计 **519 tests 全绿**；02:40 探针 32.7GB

## 守护期小件二（02:45-02:58）
- alt_index/ops（4：remove 双态/segments+stats 对齐/非法区间空/len 生命周期）
- pipeline_core/wal 0→主路径（4：InMemoryWal 序号覆写/flush no-op/WalLayer 洋葱记录序/
  读穿透 + wal() 访问器）——存算管道洋葱模型首测
- storage 累计 **527 tests 全绿**

## 守护期小件三（03:00-03:10）
- pipeline_core PipeStage trait 默认语义（1：forward/backward 恒等 + is_reversible + Core 能力）
- storage 累计 **528 tests 全绿**；03:09 探针 32.8GB

## 守护期小件四（03:10-03:20）
- tiered_store/backends/local_file（4：恶意表名 sanitize 兜底/list 多表隔离删除/
  lsn_for 默认 None/from_data_dir 空路径 None）
- storage 累计 **532 tests 全绿**

## 守护期小件五（03:22-03:35）
- object_store 验真：内嵌 5 测试（roundtrip/隔离/missing/恢复链）需 --features object-store
- **storage 全 feature 矩阵（object-store+failpoints）：541 全绿**（较默认 532 +9）
- CI 行动项强化：storage 三 feature（object-store/failpoints）+bitcask 两 feature 均应入矩阵

## 守护期小件六（03:42-03:45）
- utils/filter SIMD 5.96→主路径（7：六算子标量矩阵/批量-标量一致性/专用-通用等价/
  100 元素跨段/key_range 开转闭收敛语义[$gt 10 → low 11]/parse 裸值 Eq/Null→0）
- storage 累计 **539 tests 全绿**

## 守护期小件七（03:45-03:46）
- utils/type_convert（5：JSON 全类型映射/CV→Compact 等价族/map 按序投影缺列 Null/
  vec 直装/compact 序列组装）
- storage 累计 **544 tests 全绿**

## 守护期小件八（03:47-03:58）
- observe ChangeBus pub/sub（4：订阅接收/表隔离过滤/lsn 单调/多订阅者广播）
- storage 累计 **548 tests 全绿**

## 守护期小件九（05:12-05:24）
- columnar_store/block 47→聚合主路径（7：zone map 计算/auto_encode 幂等/filter 谓词/
  set 原地+越界安全/count_non_null/sum/min/max 含 Null 与空块）
- storage 累计 **555 tests 全绿**

## 守护期小件十（05:25-05:35）
- compute_zone_map 混家族补强（2：Str+I64 保守 Null + distinct 全量/Bool 同族非 Null）
- storage 累计 **557 tests 全绿**

## 守护期小件十一（06:17-06:25）
- pax_io_read v3 CRC 错误分支（3：超短拒/CRC 篡改拦截/体截断）
- storage 累计 **560 tests 全绿**

## 守护期小件十一续（06:28-06:31）
- pax_lazy LazyPaxSource 依赖 .idx sidecar（仅 PaxStreamTableWriter 产生），单元造文件成本高 → 跳过
- storage 累计 **560 tests 全绿**

## 凌晨守护收束（07:57 终检）
- 全程内存探针：04:16 32.7 / 04:47 31.9 / 05:11 32.4 / 05:39 32.0 / 06:16 31.8 / 06:55 32.3 / 07:57 33.1 GB——机器安全，无挤压
- 守护期共 11 批小件：storage 523→560（+37 测试），全绿
- 跳过项：pax_lazy LazyPaxSource（依赖 PaxStreamTableWriter 侧翼 .idx，单元造文件成本高，集成已覆盖）

---

# Phase4 总收口（2026-09-14 09:34）

## 全程最终成果（R1-R18 + 守护期 11 批）

### 覆盖率（llvm-cov --lib 全量口径）
| crate | 原始基线（9/12 晚） | 最终 | 累计提升 |
|:---|:---|:---|:---|
| pks-bitcask | 56.47% | **71.21%**（复测峰值 71.50） | **+14.74** |
| pks-storage | 33.71% | **44.99%** | **+11.28** |
| pks-distributed | 63.54% | **66.74%** | +3.20 |

### 测试存量
- bitcask：640 → **772**（+132，3 ignored 留档复现）
- storage：151 → **560**（含 9/13 白天 +87、9/14 凌晨守护 +37；5 ignored）
- distributed：190 → **209**（+19）
- 三 crate 合计新增约 **320 个用例全绿**

### 真 bug 与缺陷登记
| # | 问题 | 状态 |
|:---|:---|:---|
| 1 | scan_range/filtered_scan V3 丢行 | ✅ 已修（R1，741 回归） |
| 2 | $or 块路径全表放行（row_matches_filters 无逻辑算子） | 🟡 ignore 验收留档（需递归求值器 PR） |
| 5 | scan_raw_direct flush 后返回空（DI 完整但 mmap 路径 0） | 🔴 ignore 留档（白天专项） |
| 3/4/6 | 块级剪枝/Decimal scale/replace verifier | ✅ 设计行为确认记录 |

### 交接清单（下一轮接手人须知）
1. **白天专项两个**：
   - 缺陷 #2 $or：crates/pks-storage/src/pax_backend/utils/filter.rs（row_matches_filters）实现 $or/$and/$nor/$not 递归求值；验收用例 scan_filter_tests.rs::logical_or_via_block_path（#[ignore]，修后去 ignore 跑绿）
   - 缺陷 #5 direct scan：crates/pks-bitcask/src/bitcask/engine/direct_scan_raw.rs；复现 bitcask_engine_insert_tests.rs 内 2 个 #[ignore]；线索 DirectIndex 30 条完整（instrument 实证）但 reload_mmap_for_region/get_journal 静默失败
2. **未提交**：全部改动叠加工作区未提交（纪律）；新增测试文件见各轮明细；源码修复 2 文件（range_scan.rs / filtered_scan.rs）+ pks-common/error.rs（IoContext Display source 链）
3. **工具产出**：benches/bench-load-guard.ps1（bench 前置内存守门）、scripts/proptest_regression_gate.py（孤儿目录清理已入库 e5344f5e）
4. **覆盖下一轮候选**：bitcask serialize/fast_scan.rs 剩余 V3 分支、distributed storage_impl 多节点拓扑 mock 工厂、storage pax_table_write.rs 30.88%（2769 行写主路径）
5. **口径注意**：llvm-cov 连续跑 profraw 陈旧风险（get.rs 6% 假象教训）；评估应含 --test 集成口径（crash_recovery 教训：lib 0% ≠ 无测试）

## 守护期（9/14 04:16-07:57）流水
- 机器安全全程：free 31.8-33.1GB，7 次探针无挤压
- 11 批小件 storage 523→560：field_index get_ne 族 6、columnar zero_copy 复测、pax_io_read CRC 错误分支 3、block 聚合 7、混家族 2 等
- pax_lazy LazyPaxSource 因依赖 PaxStreamTableWriter 侧翼 .idx 跳过（集成已覆盖）

---

# 白天专项（2026-09-14 09:50 起）

## 缺陷 #2 ✅ 已修（6beb2a43）
- row_matches_filters（pks-storage/utils/filter.rs）增加 FilterOp::Or/And/Nor/Not
  前置分支，委托 pks-common eval_filter_op_logical 求值（与 filter_rows 同语义）
- 连带修复：parser 顶层 $not 标准形态 {"$not": {cond}} 此前落入 Eq(整对象) 永不匹配
- 验收：logical_or_via_block_path 转正 + 新增 $and/$not/$nor 3 测试，scan_filter_tests 9 全绿
- 回归：storage 564 / common filter 30 / backend_utils 106 / executor compound 19 全绿

## 缺陷 #5 ✅ 关闭（定性：非 bug，调用契约）
- 复查：scan_raw_direct 现文档化契约 = DirectIndex 已启用 + 行格式 value + 已 flush
- 5 个 scan_raw 测试全绿（含 flush 后 30 行全回场景）
- R17 时"空返回"根因 = 测试未满足契约（mmap 只覆盖已落盘 journal），非源码缺陷

---

# 白天续战（2026-09-14 10:00-12:00）

## pax_table_write.rs 深水区成果
| 模块 | R3 终值 | **本轮复测** | 提升 |
|:---|:---|:---|:---|
| pax_table_write.rs（2769 行写主路径） | 30.88% | **53.34%**（分支 54.02%） | **+22.46** |
| pks-storage TOTAL | 44.99% | **56.77%** | **+11.78** |

- bulk_insert_columnar 深路径 2 测试（8200 行全类型往返 + null 混合）
- recluster_sorted Block 路径 3 测试（3000 行多块重排 + 删除压实 + null 尾排 + JSON buffer 混合 + 不存在列零返回）
- 覆盖分支：build_block_generic 全 ColKind 分派 / adaptive_block_size / register_blocks_batch /
  Loc::Block·Buf·BufC 三态 gather / deleted 压实 / null 键尾部
- 期间误报一次 str 列全 Null（测试数据 5 列给 4 值类型错位），修正后产品行为正确

## 今日提交链（7 个）
c5d5208b 113 测试文件 → 26107984 V3 修复 → ebc4dc4d utils 闭包 → 6b97d4d0 台账
→ 6beb2a43 缺陷 #2 → cfe34554 bulk 深测 → f3025d5a recluster 深测

## distributed 补测（12:10）
- storage_impl 34.32% → 34.59%（+0.27；TOTAL 67.23→67.29）
- 接口面已全（replace_binary + two_phase 生命周期补齐），剩余缺口在
  leader_dml 深分支/转发失败路径（需复杂拓扑模拟，投入产出比低，挂下轮）
- distributed 245 测试全绿

---

# 午间批次（2026-09-14 12:00-12:20）

## 新增深测（a956fff5 / 717ec6d1）
| 模块 | 基线 | 测试文件 | 内容 |
|:---|:---|:---|:---|
| pax_backend/mod.rs | 6.79%（1179 行） | mod_tests.rs（7） | WAL LSN/replay、save↔open_path/lazy 往返、空目录空引擎、insert_many_typed 全类型、TTL scanner 起停、诊断接口 |
| pax_backend/backend_impl.rs | 28.19%（1419 行） | backend_impl_deep_tests.rs（7） | PITR 两极锚 + 跨表过滤、事务 commit 可见/rollback 幂等、配置接口往返、scan 五变体族一致 |

## 疑点登记（不动主路径，待产品定夺）
- **#7 count/scan 口径不一致**：count() 走列存口径（key_index+buffer），不含未旋转
  bitcask 热区行；scan() 合并热区行——同一时刻 insert_binary 单行后 count=0、scan=1。
  backend_impl.rs:713 count 的 bitcask 回退只在"表不在 pax_tables"分支。
- **#8 current_lsn 与 PITR AS OF 窗口**：current_lsn 是 fetch_add 预分配游标，且
  wal_sync 的 barrier entry 也消耗 LSN——实测 mid=current_lsn() 点的 AS OF 可包含
  后续 insert。PITR 中间点需另行定义（如按条目计数/时间戳序）。

## 环境备注
- 12:17 起同事 fuzz 编译任务占内存（rustc 11.2GB），本线暂停 cargo，转纯文档。
