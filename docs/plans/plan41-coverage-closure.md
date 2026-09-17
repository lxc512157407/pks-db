# Plan 41-C — 五大洼地覆盖收敛轮次计划（2026-09-17 立项）

> 来源：用户拍板"把这 20 多轮搞成计划形式一步步执行"。
> 前置挤水分（2026-09-17 实测）：五洼地 crate src 总量 ~171K 行（非旧口径 140K），
> 按最新覆盖率算**真实未覆盖 ≈ 57K 行**。38 个 >300 行零内嵌测试文件 = 20.4K 行
> 是最高价值切片（python 全量扫描，已剥 `#[cfg(test)] mod` 计数）。

## 一、目标与天花板（诚实口径）

| 项 | 值 | 依据 |
|----|-----|------|
| 总目标 | 五洼地行覆盖率 → **80-85%**（llvm-cov 解门口径） | lib 测试结构性天花板（§11.30 结论） |
| 阶段 1 | 38 个零测试大文件（20.4K 行）清零 | 本文档轮次表 |
| 阶段 2 | 薄覆盖文件（<0.5 测试/百行）加密 | 阶段 1 完成后重扫描生成 |
| 明确不做 | 98% 全仓（需集成路径单测化，数月级）| §11.30 评估，不重开 |

## 二、轮次表（每轮 = 文件级批产 6-8 文件，~70 测试，模式同 2026-09-17 两轮实证）

| 轮 | 靶点（文件 → 行数） | 预估测试 |
|----|---------------------|---------|
| R1 | pax_io_column(1370) + pax_io(849) + pax_stream(532) + wal_codec(312) | ~60 |
| R2 | pks_provider(1591) + pks_scan_exec(815) + copy_engine(1414) | ~60 |
| R3 | bitcask txn_journal/mod(690) + journal/core(648) + backend_impl(494) + insert(493) | ~55 |
| R4 | bitcask update(446) + engine/insert(425) + engine/scan(416) + open(400) | ~50 |
| R5 | storage_trait(660) + backend_impl(1160) + executor lib.rs(486) | ~55 |
| R6 | aggregate_helpers(453) + spatial_ops(403) + graph_query(357) + agent_memory(356) + intent_gate/policy(349) | ~50 |
| R7 | codec×2(645+383) + profile(413) + row_codec(338) + fast_scan(337) | ~50 |
| R8 | tiered_store/core(334) + hash_index_write(327) + region/manager(316) + gc_worker(314) + sharded_key_index(302) + camal_tuner(302) + value_reader(302) | ~55 |
| R9-R10 | graph.rs(341) + group_commit×2(341+306) + 剩余零测试文件扫尾 | ~40 |
| R11-R14 | 阶段 2：重扫描薄覆盖文件清单生成后批产 | ~200 |
| **合计** | **~20.4K 零测试行 + 薄覆盖加密** | **~700 测试** |

## 三、每轮固定流程（纪律）

1. **让行检查**：`git status` 脏文件 + cargo 进程 + mtime（并行会话域零接触）；
2. **批产**：python 脚本一次追加全部测试（禁 heredoc——截断事故两次实证）；
3. **统一验证**：`cargo check -p <crate> --lib --tests` → 逐模块 `cargo test -- --test-threads=2`；
4. **修红原则**：先假设测试错（API 误用/行为臆断），grep 源码实锤后才动断言；产品 bug 单独登记；
5. **回归**：新测试所在模块全量跑（含存量，零破坏验收）；
6. **收账**：轮次结果追加到本文件（行覆盖估算 + 测试数 + 发现的产品语义）。

## 四、进度台账

| 轮 | 日期 | 新增测试 | 状态 |
|----|------|---------|------|
| 前置轮 1 | 2026-09-17 上午 | 30（pax_table_write/select/arrow_conv 深面） | ✅ 全绿 |
| 前置轮 2 | 2026-09-17 下午 | 72（pax_blocks/aggregate/value/typed_column/migration_tasks/update/delete） | ✅ 全绿 |
| R1 | 2026-09-17 | **35**：wal_codec +7（三操作×八值类型往返/H110 数组对象 tag/逐级截断不 panic/未知 tag 容错）；pax_stream +7（流式写全生命周期/idx 旁车四元组/声明不符拒/多块边界键域不重叠/v1-坏魔数降级）；pax_io_column +8（read_cv 六变体往返+帧长精确+逐级截断+未知 tag→Null+非法 UTF-8 拒+并行读闭环+损坏 row_count 拒）；pax_io +6（None/Lz4/Zstd 三算法往返/2100 行多块/覆盖写替换语义/空表往返/缺文件 Err）；**R1 四文件 0 测试→35，模块回归 13/24/8/6 全绿** | ✅ 全绿 |
| R2 文件1 | 2026-09-17 | **pks_provider.rs 6→45**（+39）：row_matches_expr 全算子矩阵/标量转换族（inf canonical/Decimal scale/build_push_filters 同列多 op 跳过/非数值列范围跳过）/RangeHint BETWEEN 合并+Decimal 字段序锚（value,precision,scale）/pushdown 三态（eager eq=Exact 实锤）/statistics Exact 行数/DML 闭环（INSERT-VALUES/DELETE 行级复核/空 filters 第四刀拒删/UPDATE/TRUNCATE/不可变表拒） | ✅ 全绿 |
| R2 产品修复 | 2026-09-17 | **🔴 字面量在左算子反转真 bug（已修源码）**：row_matches_expr 对 `20 > v` 镜像形态把 col_lit_pair 归一后的 (v,20) 仍按原算子 Gt 求值（=v>20，语义反转）——DELETE 行级复核的防御路径缺陷。SQL 到达前通常已被 DF 规范化为列在左故语料未暴露。修复=镜像时翻转非对称算子（Lt↔Gt/LtEq↔GtEq），测试锁死 | 📌 |
| R2 语义实锤 | 2026-09-17 | ①DML 返回契约=单行 UInt64 count batch（行数恒 1，值在列里）；②~~replace_binary 直写对 count() 不可见~~ **🔴 发现即修（用户拍板）**：Q1 公式补热区键并集（key_index O(1) 查 + 未旋转 buffer 线性扫去重），热区空保持 O(1) 快路径；回归 4/4（纯热区/重叠去重/未旋转并集/纯热区表）+ provider 45/45；③$ne 在 build_range_hints 留空条目（等价无剪枝，无害） | 📌 |
| R2 文件2 | 2026-09-17 | **pks_scan_exec.rs 3→20**（+17）：apply_dyn_filters 直通/裁行/AND 合取/非布尔保守放行；owner_prune_chunk 全分支（全命中零拷贝/部分命中 Err fail-closed/NULL owner 拒/缺列 Err/非字符串 Err）；partition_statistics Chunks Exact（总和+分区）+ null_count 列统计；重复 execute 同分区响亮报错（take 契约）；空投影 row_count 钉行数；越界 Err；Display/metrics | ✅ 全绿 |
| R2 文件3 | 2026-09-17 | **copy_engine.rs 3→25**（+22）：validate_condition 注入矩阵（分号/注释/13 关键字/updated_at 不误杀）；quote_col 转义；compute_batch_crc 确定性+字段序无关+行序敏感；build_entity_from_mappings；kind 全前缀 legacy 解析+JSON 优先+未知 Generic 兜底；__foreign_tables 持久化闭环（幂等/覆盖/anagram 不碰撞/删除语义）；copy 集成 7 闭环（全量/条件/注入拒/立即取消/进度回调/Append 翻倍/Overwrite 替换） | ✅ 全绿 |
| R2 产品修复#2 | 2026-09-17 | **🔴 key_range 端序颠倒真 bug（已修源码，两处）**：负主键生成序为降序（i 越大越负），原实现取批首存 min 槽、批尾存 max 槽——单批 key_range=[-1,-3] 空区间，**按区间回滚会漏删本批数据**。修复=批内显式 min/max 提取（copy_cancellable + copy_with_progress 同款两处），测试锁死 key_range_min=-3/max=-1 | 📌 |
| R2 可用性挂账 | 2026-09-17 | owner_prune_chunk 对 VarStr/Compact owner 列【部分命中】裁不动 → Err fail-closed（安全方向正确：无泄露；prune_chunk_by_rows 仅支持 I64/F64 变体）——部分命中场景 lazy 查询报错而非裁行返回，可用性归 P3 RLS 域裁决 | 📌 |
| R3 | 2026-09-17 | **靶点修正**：txn_journal 实有 13 测（`#[path]` 外部 tests.rs——python 扫描假象，§11.42 三类假象重演）、journal/core 已有 swap+reader 9 测，真靶点收缩为 backend_impl/insert/core 主路径。**+24**：backend_impl 0→10（建表幂等拒/drop 清理/table_has_field/空批 Ok/region_size 溢出防护/配置 setter 往返/加密开关/txn 生命周期）；insert 0→8（field_type_value_size 16 变体精确矩阵/record size 估算/insert→tombstone 清除 Layer5/replace 双快照 rollback 还原【insert 快照删行+覆盖快照还原旧值】/批量分块等价）；journal/core 76→82（append/batch 偏移递增不重叠/read_at mmap 读回/空批 no-op/write_pos 推进）。**回归：backend_impl 22、insert 8、journal 82 全绿** | ✅ 全绿 |
| R3 语义实锤 | 2026-09-17 | ①**storage 层无 MVCC**：insert_with_txn 即时可见（隔离在 executor 层），storage txn 价值 = undo journal 支持 rollback 还原（rollback 测试锁死：insert 快照删行/覆盖快照还原旧值）；②**drop_table 双源不一致**：清 entity_graph+tombstone 但不清 engine namespace——list_tables（engine 视角）仍列已 drop 表（挂账归 storage 域：注销 ns 影响 tombstone 持久化语义）；③journal 偏移契约：append 返回 payload 起始（不含帧头），read_at(mmap) 精确读回 | 📌 |
| R4 | 2026-09-17 | **engine 域 +18**：engine/insert 0→8（覆盖语义+record_count/offsets 对齐/insert_many_raw 新增计数/build_secondary_indexes 重建/幂等回归锚/create_namespace 重复拒/未知 ns Err）；engine/scan 0→8（iter/iter_values/iter_where 谓词矩阵/for_each_value/query_by_field 空+命中/2100 行 dirty 降级全扫描）；engine/open 0→2+3 ignore（空目录/实例隔离）。**回归：engine 模块 62 过 + 3 ignore 零失败** | ✅ 全绿 |
| R4 🔴 产品缺陷 | 2026-09-17 | **reopen 后 NamespaceNotFound（最小重现已 ignore 登记）**：create_namespace+insert_many+flush → drop → PksEngine::open 同路径 → record_count/get 报 NamespaceNotFound——namespace frame 持久化或 recovery 回放缺口。**次生问题**：测试失败 panic 后 Journal AsyncIoWorker（rx.recv 后台线程）阻塞进程退出，孤儿进程锁测试 exe 致 LNK1104 连发（两次清理 19480/30664）。归 engine 域：①Namespace frame 恢复缺口；②panic 路径进程挂 | 📌 |
| R4 语义实锤 | 2026-09-17 | ①PksEngine::open 是**文件基**语义（region 0 = 该文件；传目录 = Journal::open 目录 → Access Denied，open_path 因此先 join("pks.data")）；②DirectIndex 刷新修复锚：同 key 覆盖写后 get 必读最新值（Plan 3 幂等性）；③insert_many >2048 行置 field_indexes_dirty → query 走降级全扫描仍命中 | 📌 |
| R1 语义实锤 | 2026-09-17 | ①v3 块帧 = [crc32:u32][payload]，read_pax_block_parallel 吃裸 payload（直接对拍须跳 4B CRC 头）；②read_pax_idx 坏魔数 Err vs read_pax_idx_stats 坏魔数降级 None（两读器容错口径不同，均锁定）；③Decimal128 盘格式只存裸 i128（scale 权威在 schema，读回 scale=0 占位） | 📌 |
