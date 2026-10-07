# Plan 61：通用数据库最终残缺补充（测量门已过版）

> 日期：2026-10-07。状态：**清单定稿，P0 批次开工**。
> 前置核验：本清单逐条经 git + 源码接线点实证（非转引文档），已剔除全部"已完成"项与"有意不做"项。
> 标尺：`MEMORY.md` 定位——通用 OLTP × 强多模态组合，非 PG/MySQL 平替；不做 PG L3 / PAX v6 / SSI / 替代存量 MySQL 主库。

## 〇、两道测量门的结果（2026-10-07 实测，决定优先级）

| 门 | 门槛 | 实测 | 判定 |
|---|---|---|---|
| ① 同表写串行持锁占比 | <15% ⇒ Item1 降级 | **47.4%**（8线程 0.97M vs 单线程 1.53M，净亏 37%） | **门槛未过，Item1 维持 P0**。报告：`benches/reports/table_write_lock_gate_20261007.md`，测试：`crates/pks-storage/tests/table_write_lock_serialization_bench.rs` |
| ② UUID/字符串主键占比 | >30% ⇒ Item2 升级 | **仓内实体 2.3%**（I64 303 / String 6 / Bytes 1）；SQL 语料 0.23%（紧邻匹配 17/7241） | **门槛未过，Item2 不升级**（代理主键收尾即可，勿扩 trait） |

口径注：门① 是"每行一锁"的最悲观口径（上界）；门② 语料侧计数受行内噪音影响取紧邻匹配。

## 一、P0（"通用"二字成立的前提）

1. **权威持久化二级索引**（B+tree 或等价物；按 storage-form-selection-20261007 §四，等价物=LSM/排序串方向，B+tree 原地更新形态已否决：写放大严重）。【2026-10-07 深夜：语义层权威化已落地（写后重启不再全表重建），增量化格式挂账】落地物：`PaxBackend::index_recovery_keys`（pax.wal ∪ pax.wal.old ∪ bitcask 热区键集，backend_wal.rs）+ `correct_loaded_cache_from_recovery`（sql_index.rs，快照加载后按恢复键集逐键 storage.get 点查对账，remove-then-add 幂等，超帽 8192 止损回退重建）——`loaded_from_disk` 钝器（首写即全表重建）已删。测试：sql_index recovery 4 项 + pax_backend 602 全绿。成本账：`benches/reports/sql_index_persist_cost_20261007_v3.md`（写路径 serde_json 全量重落盘 270-415ms 是剩余瓶颈 ⇒ 增量持久化格式 = 剩余半步，形态对齐 PAX-SSTable 选型：快照 + 增量层，Change Buffer 永久不做）。HANDOFF 口径已同步（其"补记·口径修正"行）。
2. **Item2 收尾（代理主键 SQL 主表侧接线）**：`StorageBackend::insert(key: i64)` 不改（10-07 已裁决）；业务键降普通列 + seq:i64 代理主键模式从 RESP 迁到 SQL 建表层。测量门②已判不扩 trait，收尾即止。
3. **Item1 收尾**：①compaction 触发策略选型（低峰定时 / 写放大阈值 / 用户 DDL 三案）；②读路径块内二分接线（`scan_columns_pruned` 返回块内行级子集；实现照抄 bitcask `SortedFieldIndex` 的 `partition_point` 两级模式）；③ DataFusion 免 SortExec（provider 声明输出有序，plan60 §9.3.5 挂账）。
4. **写并发缓解立项**（门① 数据驱动）：同表写串行 47.4% 持锁 + F9 读路径 5x 退化 ⇒ "免锁读三案"（F9 报告）评估 + 写侧分锁粒度评估。候选先例：ZSet 轻量 MVCC（读持不可变快照、写无读者原地改，`zset_tree.rs:1-20`）。

## 二、P1（接近生产必需）

1. **隔离级可声明化 + 死锁检测**：SET TRANSACTION 现 no-op（route.rs:915）；死锁仅 5s 超时。oltp-track-decision 自估 1.0 人月（不含 SSI，2 人月省掉）。
2. **SQL 兼容长尾**：mtr v5 17305 err 中 Top30≈5000 已归类，约七成长尾待指纹归类；③⑤ 方法已验证可复制。点名小项：INSERT RETURNING、ALTER COLUMN TYPE 真实变更（G-02 storage 钩子）。
3. **plan53 super-MVCC**：三项正解（OCC 乐观验证 / key 级写写验证 / 文件快照 AS OF）已定未施，排期在 plan46 batch-1 后。

## 三、P2（规模化与生态）

1. 用户可见**兼容性矩阵页**（诚实拒绝 ~192-255 处资产化；plan52 P0 待办，IMPLEMENTATION_ADEQUACY.md 是底稿）。
2. 生态四空白：语言 SDK（仅 118 行 Python ctypes）、原生 JDBC/ODBC、告警系统（alert_* 死配置）、定时备份调度器（auto_backup_enabled 死配置）。
3. 工程化：真实引擎挂上 pks-deterministic-sim（现仅参考模型）、跨进程混沌注入、plan45 S4a `memory_arbiter.rs` 接线或删。

## 四、护城河侧（多模态）

1. **limit-aware 预算分配**：差异化三件套唯一未落地件（RRF 融合、pre/post-filter 选择器已在生产路径）。
2. HNSW 批量构建 + 100 万向量验收（plan49 Task 3）；Flat 索引本体（现映射回 HNSW）。
3. 向量×OLTP 同表写放大实测（全 docs 无数据）。
4. `hybrid_search.rs` 统一入口 dead_code 双实现：接线或删（与 text_hybrid_ops 收敛为一套）。

## 五、明确不做（勿再入清单）

PG L3（追平 PG 通用 OLTP 水位）/ PAX v6 / SSI（省 2 人月）/ 替代存量 MySQL 主库 / 行级 MVCC（架构有意拒绝，OCC+RR+2PL 等价覆盖）。

## 六、执行顺序（本轮开工）

测量门（已完成）→ P0.1 持久化索引（先做 HANDOFF 口径同步，再照抄 ZSet 落盘协议）→ P0.4 写并发缓解评估 → P0.3 Item1 收尾三件 → P0.2 Item2 收尾 → P1.1 隔离可声明化 → 其余按梯队。

## 七、执行日志（滚动追加）

- 2026-10-07 深夜：P0.1 权威化对账收口。工作树实现（含同事 WIP 合流）：`index_recovery_keys`（backend_wal.rs）+ `correct_loaded_cache_from_recovery`（sql_index.rs）。修复三处：测试脚手架 schema 重放、row_count delta 虚增（重发键）、CAP 前置（超帽免白付反序列化）。4 恢复测试全绿 + 模块 30/30 零回归。bench 三版演进（v1→v3）落 `benches/reports/sql_index_persist_cost_20261007*.md`。**P0.1 剩余本体 = 增量持久化格式**（C1/C2 写路径 270-415ms 仍受全量 JSON 重落盘支配）。真实稳态（热区有界、键集百级）加载收益量化挂账。
