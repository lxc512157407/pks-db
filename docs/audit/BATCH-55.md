# BATCH-55 登记册（wire_compare v11 系列——pgbench TPC-B 双臂终判驱动的写路径修复链，2026-10-08~09）

- 基线 commit: 54a280780 → 44ad4a2c2 → c54d1d581 → 47b643e17（v11 / v11.6 / v11.7 / v11.8）
- 审核者 / 复核者: ZCode（探针取证 + 线上受控实验自证）
- 范围声明: pgbench TPC-B 双臂终判触发的写路径缺陷链。首发现 = 负数算术赋值被拒；追凶中探针实锤「UPDATE 冷区 key 产单列残行（PK 读永久失效）」——8 轮（v11→v11.8）4 commit 闭环。完整时间线与证据链见本机账本 `benches/reports/wire_compare_20261007.md` v11~v11.8 节。

| 编号 | 定级 | file:line | 现象 | 处置状态(修复/排除/暂不动) | commit | SLT 回归锚点(路径或"无,因为…") |
|------|------|-----------|------|--------------------------|--------|-------------------------------|
| 55-🔴-1 | 🔴 | crates/pks-sql-compat/src/translator/translate_dml.rs（arith_self_assignment） | **负数常量算术赋值被拒**：pgbench random(-5000,5000) 代换产物 `SET x = x + -300`（sqlparser 落 UnaryOp{Minus, Value}）报 "only literal values"。TPC-B 契约级缺陷（delta 可负是业务常态） | 修复：剥负号折进算子方向（+(-n)→$sub n、-(-n)→$add n）；乘除负数不猜语义仍拒绝 | 54a280780 | crates/pks-sql-compat/src/translator/tests.rs probe_production_update_translation（负数折叠产物断言） |
| 55-🔴-2 | 🔴 | crates/pks-common/src/backend_utils/utils/update.rs（checked_non_negative） | **Sub/Dec 负结果门过严**：有符号列（I64/F64）越过 0 被拒——SQL 合法语义（TPC-B delta ±5000 必触）；旧门实为臆想约束 | 修复：有符号列允许负结果；U64 无符号面保留负门显式报错。顺带 4 个旧断言改拒绝语义（V3 typeless 位模式污染防线一致性） | 54a280780 | pks-common update 面 802/802 |
| 55-🔴-3 | 🔴 | crates/pks-storage/src/pax_backend/backend_helpers/rotate.rs（spawn_hot_region_cleanup Ok(true) 分支）+ crates/pks-bitcask/src/bitcask_backend/delete.rs（invalidate_cached_row 新增） | **rotate 清 journal 不失效 record_cache → UPDATE 产单列残行 → PK 读永久失效**（本轮主犯）：sync-clean 删 engine 层（journal/index/direct_index）但 backend 层 record_cache 残留 → trait get 命中脏缓存误判行存在 → pax update 热区守卫放行 → bitcask update_with_txn_impl 的 engine.get 判 None → UPSERT 造「全 Null+单列」残行 [N,N,11,N,N,N] → 写回进缓存污染自强化。UPDATE-PROBE2 分支点探针逐语句捕获（fz1/fb2/fc3 三表 100% 复现；热区 key 不触发、DELETE+重 INSERT 可恢复=运行态污染） | 修复：BitcaskBackend::invalidate_cached_row(table,key) + rotate cleanup 成功分支调用——engine 删净即缓存失效。UPSERT 造行契约保留（no-op 方案破坏 12 契约测试已弃）。线上终验 fx9 序列：冷 key UPDATE 后 PK 读正常/多 key 轮测/SELECT * 无 NULL 报错/count 10000\|10000/算术 +5 值正确——残行现象消失 | 47b643e17 | crates/pks-storage/tests/pax_rotate_get_loss.rs 7 项（水位 rotate/强制 rotate/6 列系统列 schema/读改读交错）。注：in-process 无线上毫秒级时序，线上受控序列为主锚（复现脚本留存本机 F:/pks-tmp/） |
| 55-🟠-4 | 🟠 | crates/pks-bitcask/src/bitcask_backend/update/{update_rows,update_atomic}.rs 三处 | **UPDATE 反序列化失败静默回 null_row 写回**：旧行字节 open/deserialize 失败时 fallback 空 values 行照常写回 =「全 Null+单字段」错位行（fc_t 表实锤 count(aid)=9999、坏行 `\|\|-200\|`） | 修复：三处 fail-closed 显式报错拒绝覆盖。根修复（55-🔴-3）后此路径成为纵深防御层 | 54a280780 | update_deep_tests.rs update_refuses_corrupted_existing_row ×2 |
| 55-🟠-5 | 🟠 | crates/pks-storage/src/pax_backend/backend_impl/write.rs（update_with_txn__shell） | **update_row 返回值被丢弃 + 双层分裂**：key_index miss 静默丢更新；pax 更新而 bitcask 残留旧行时读优先层永久遮蔽新值 | 修复：①miss 且此前可读显式报错 ②pax 更新后以合并行回填热区（map 过滤 _pks_ 前缀与 $vector 列） | 44ad4a2c2 | 同 55-🔴-3 测试套 |
| 55-🟠-6 | 🟠 | crates/pks-storage/src/pax_backend/pax_table/table_write.rs（update_row/delete_row buffer 查找） | **buffer 读写序不对称**：get 用 .rev() 取同 key 最新（LWW），update/delete 用 position 取最旧——同 key 双条目时读最新改最旧必然分裂 | 修复：rposition 对齐 LWW | 44ad4a2c2 | pax_table 122/122 |
| 55-🟡-7 | 🟡 | crates/pks-bitcask/src/bitcask_backend/update（三处列循环）+ pax write.rs（回填 map） | **`_pks_*` 元数据列泄漏进 bitcask 位置数组**（与 $vector* 同族漏网）：uid 回填单列 patch 经 Row::set 追加未知列 → N 列 field_types 序列化错位。追凶中期疑凶，根修复后降级为卫生修复 | 修复：列循环剥 _pks_ 泄漏列（后续细化为 is_meta_leak_column 区分 schema 内/外——schema 内 _pks_uid 是 uid 回填依赖的正常列）；回填 map 同款过滤 | c54d1d581 | bitcask update 52/52 + executor uid 面 |
| 55-🟡-8 | 🟡 | crates/pks-datafusion/src/router/df_view_dml.rs | 同事 WIP sqlparser API 未适配阻塞构建（ObjectNamePart 包裹/with_ordinality 字段，6 编译错） | 最小编译适配（语义不变）解除阻塞 | c54d1d581 | 无（编译门即锚） |

## 附：诊断资产（env 门控，默认零开销）

- `PKS_UPDATE_PROBE=1`：pax update_with_txn__shell 三态探针（hot/pax/update_row 前后全列 dump）+ bitcask update_with_txn_impl 长度探针（BC-PROBE）
- `B48_PROBE=1`：rotate scan/clean 探针（既有，本轮复用）
- 回归测试：pax_rotate_get_loss 7 项 / paced_batch_repro / ttl_scanner_repro / bitcask 批量复现 9 文件 / executor bulk_multibatch_integrity 5 项

## 经验教训（AUDIT-SOP 方法论印证）

1. **探针优于推理**：本轮 3 次纸面定罪（列数不一致/读写序/系统列泄漏）全部被下一步实测推翻或降级；最终真凶（rotate 缓存失效缺口）靠分支点探针逐语句钉死。纸面因果链再自洽也要被一行探针输出校验。
2. **契约测试是护栏不是障碍**：no-op 修复破坏 12 个 UPSERT 契约测试被迫回退——正确修复位置在污染源（rotate cleanup），不在受害路径（update 造行）。
3. **in-process 复现的边界**：线上毫秒级网络时序与 rotate 窗口的交织在同步测试中踩不进——16 项 in-process 全绿 ≠ 无缺陷；env 门控探针 + 线上受控实验是必要补充。
