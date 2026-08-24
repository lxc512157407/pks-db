# S3-c pks-storage 画像报告（2026-08-24，纯侦查零改动）

口径：`src/storage/` 全量 757 文件 214K 行（生产 307 + 测试 450）。
方法：子目录 shim/实码判定 + 生产面跨域扫描 + 子树依赖矩阵（python 脚本，
排除 *_tests.rs 与 19 个已迁 shim 目录、round*/cov_*/debug_* 伪装者）。

## 一、范围与终态归属（对照蓝图）

| 归属 | 内容 | 行数 |
|---|---|---|
| **pks-bitcask**（蓝图 S2 欠账，前置批） | bitcask 20.1K + bitcask_backend 5.4K + camal_tuner 964 | ≈26.5K |
| **pks-storage 本体** | pax_backend 13.1K + wal 1.3K + pks_backend 1.2K + region 1.0K + gc_worker 1.2K + pax_compress 1.5K + pax_incremental 0.9K + tiered_store 2.0K + filter_optimizer 1.1K + alt_index 0.7K + field_index 0.3K + secondary_index 0.4K + secure_record 1.0K + crypto_guard 0.6K + pipeline_core 0.7K + storage_strategy 0.4K + table 0.1K + sandbox 0.2K + binary_codec 0.7K（蓝图 codec 归 common，见批1）+ 顶层实码散装 ~3.7K + mod.rs 1.4K | ≈33K |
| **已出清 shim**（19 目录/文件） | vector/graph/diskann/rtree/tokenizer/gpu/bm25/fulltext(columnar_store?)/approx/matview/learned_index×2/auto_embed/graph_rag/graph_store/graph_stream/kg_reasoner/hnsw_persist/quotient_filter/pipeline_condition/saga 部分 | — |
| **pks-ai**（蓝图既定，随 S5） | agent_memory.rs（115L，executor 侧同名文件是消费者：executor→storage 方向合法） | 0.1K |
| **pks-common 候选下沉** | binary_codec 742L（蓝图 L0 "codec 0.8K" 即此）；core.rs 43L 待执行时定性 | ~0.8K |

## 二、跨域生产依赖面（可行性证明）

全部生产面跨域引用 = 537 自引 + 已 crate 化合法边（error 59/entity 57/crypto 40/protocol 14/lock_util 14）。
12 处可疑残留逐一定性：

- `mod.rs:120` `pub use crate::executor::planner` —— #3 破环有意 shim
- `tiered_store/backends/mod.rs:23` tiered_rpc shim —— #11 破环有意
- `tiered_store/persistence.rs:28` 文档注释
- `table/handle.rs:7` `crate::plugin::IndexPlugin` —— root shim → plugin-core（#4 破环）
- 6 个 round*/cov* 引 engine/cache —— 均为无挂载死文件（见四）

**结论：storage 生产面对未 crate 化域（engine/executor/distributed）零真实依赖，S3-c 无环。**

## 三、子树依赖矩阵与基座排序

被依赖 Top（迁序参考）：pks_backend(7 子树) → columnar_store(5) → binary_codec(5) → bitcask(4) → secure_record/io_util/storage_strategy/core/bloom(各3)。

关键链：
- pax_backend → bitcask_backend + 17 个子树（顶层组装者，最后迁）
- bitcask → binary_codec/pks_backend/secure_record/gc_worker/core（L1 引 L2 基座 = 层级反向，批1 解）
- filter_optimizer → bitcask（须在 pks-bitcask 之后）
- gc_worker → crdt/region/storage_strategy；tiered_store → pax_compress/columnar_store

## 四、顶层散装三分

- **已是 shim（8）**：io_util / materialized_view×2 / hnsw_persist / quotient_filter / pipeline_condition / pipeline(15L) / snapshot(10L 待核)
- **实码（~20 文件 3.7K）**：bloom 353 / crdt 328 / text_dedup 323 / zset_view 261 / aeris_filter 258 / observer 251 / adaptive_cache 227 / observe 186 / pax_double_buffer 175 / ttl 167 / sandbox 149 / crdt_merge 143 / value_compress 124 / column_chunk_secure 123 / persistence 119 / zone_map 113 / compact 94 / pax_parallel 91 / core 43 / agent_memory(→pks-ai)
- **未挂载文件（26，实查改判）**：其中 24 个是 7-12/13 归档战役（process-*-files.py 搬 tests/）忘删的 src 旧原件——tests 侧才有权威活版本（14 个 tests/ 顶层自动发现 + 9 个 [[test]] 收编 + 1 个 audit_archive 冷存），漂移方向实证：恒真断言修复/clippy 修复/审计处置注释全打在 tests 侧。**已删（批6 前置 commit）**。另 2 个（round29_dedup/round29_error_handling）是"撤销错误归档"（0357beaf）搬回后忘挂载的真孤本，86 个真实断言零副本——**已救回**：去 round 前缀改名 dedup_boundary_tests / error_handling_boundary_tests 并挂载 mod.rs。画像教训：mod.rs 无挂载 ≠ 死文件，必须先查 tests/ 副本与 [[test]] 收编再定性。

## 五、分批方案（每批过 DoD：check -p + 根包 check --lib + 受触域测试）

| 批 | 内容 | 依据 |
|---|---|---|
| 0 | 本画像（本 commit） | — |
| 1 | binary_codec 下沉 pks-common（蓝图 codec 归宿）+ core.rs 定性 | bitcask 层级反向的唯一解；被 5 子树引用 |
| 2 | **pks-bitcask** 立crate：bitcask+bitcask_backend+camal_tuner 26.5K | 蓝图 S2 欠账；pax_backend/filter_optimizer 前置 |
| 3 | pks-storage 骨架 + 叶子层（无内部依赖 ~15 散装+小目录）+ region/pks_backend/table 基座三角 | 矩阵 Level 0-1 |
| 4 | 中层：wal/saga/gc_worker/pipeline_core/pax_compress/pax_double_buffer/pax_parallel/alt_index/field_index/secondary_index/secure_record/crypto_guard | 矩阵 Level 2 |
| 5 | 顶层组装：pax_backend + tiered_store + filter_optimizer | 依赖面最广最后迁 |
| 6 | 测试分流（450 个按引用面：纯 storage 随迁/跨域留 root）+ 24 死文件删除 | 测试归位规范条 3/4 |

每批铁律不变：热区双查（pax/bitcask 是 plan33 同事热区）、git mv 保 rename、原位 shim 保零改动、白天不起全量测试二进制。

## 六、风险

1. bitcask 20K 单批迁移面大——必要时内部再分两步（engine 先、backend 后），但同一 commit 原则不变。
2. `crate::storage::` 全库消费面（executor 194 + 根包其他域）在批 3-5 期间全部经 root `pub use pks_storage::x` shim 兜底，批 6 收口。
3. secure_record 归属（bitcask 依赖）：若批 2 时发现 secure_record 无法解耦，候选下沉 pks-crypto/pks-common，执行时现场裁定（幻影教训：先实查真身）。


## 七、执行进度（滚动更新）

- 批1 binary_codec 下沉 pks_common：**已完成**（d9c2e189，5 文件 742L，root 原位 glob shim）。
- 批2A pks_backend 契约纯件（serialize/timestamp/transaction/utils 七文件）下沉
  pks_common::backend_utils：**已完成**（0458df7e；随迁 once_cell/REGEX_CACHE）。
- 批2B pks-bitcask 立 crate：**已完成**（本 commit；bitcask+bitcask_backend+camal_tuner
  +region+gc_worker+secure_record+storage_strategy+value_compress+crdt/crdt_merge+bloom
  +core+crypto_guard 119 文件整体迁入；孤儿 From impl 随 RegionMeta；advapi32 显式链接；
  pub(crate) 升 pub 15 符号；三面 check 0 错 + 测试 151/151 绿（crypto-gm 面））。
  风险 3 裁定落定：secure_record 随 bitcask（CryptoGuard 依赖即 crypto_guard 目录，
  gm 门控随迁双侧补门，未触发下沉 pks-crypto 候选）。
- 批3-5 pks-storage 本体（骨架/中层/pax_backend 顶层）：未启动。
- 批6 死文件处置：**已完成**（本 commit；24 个 src 副本删除——tests 侧活版本在位；
  round29 两孤本救回挂载改名 dedup_boundary_tests/error_handling_boundary_tests，
  顺修 8 处 unused + 3 处恒真断言；check --lib --tests 0 错 0 警；运行时验证留夜间窗口）。
- 批6 余项（测试分流随 pks-storage 迁移）：未启动。
- 批3 pks-storage 骨架+叶子层：**已完成**（本 commit；15 散装叶 + table + columnar_store；
  孤儿 impl 随 ObserverSystem 挪入；approx-query feature 门控跨 crate impl 首例；
  check --lib/--tests/三档 feature 0 错）。
- 批4 pks-storage 中层：**已完成**（本 commit；wal/saga/pipeline_core/pax_compress/
  pax_incremental/field_index/alt_index 七目录 ~5.8K；crypto-gm feature 转发链补齐——
  批3 埋下的断裂在 gm 面暴露，新 crate 含门控代码必须同批挂根包 feature 转发）。
- 批5 pax_backend+tiered_store+filter_optimizer：**已完成**（本 commit；~16.2K 三目录；
  dashmap 双版本/rpc 断链直引/object-store 依赖组五项实查修正；S3-c 收官——
  pks-storage 终态落成，root storage 仅剩转发+测试+两处归位残留）。
- S3 尾批：**已完成**（pks-ai 立 crate + bm25 hybrid 归位 pks-vector；
  agent_memory 同名双处裁定兑现——存储层→pks-ai、方法面→S4 pks-executor）。
  **S3 全段收官**。
