# Plan 34：workspace 多 crate 拆分 + 测试归位改名（终态蓝图，六段连续战役）

> 状态：**✅ S1-S6 全部收官**（2026-08-23 S1 四契约 crate 落地 → 2026-08-25 S6
> 测试归位全批闭合 + 三档全检 + 三指标 AFTER 实测，见 :523 S6 收尾落账；
> S6 余项清单见 :544）。
> 数据源：[`docs/reports/dep_map_report.md`](../reports/dep_map_report.md)（`scripts/dep_map.sh` 复跑）。
> 前置阅读：[`benches/reports/build_profile_report.md`](../../benches/reports/build_profile_report.md)（dev-deps 必编税的原始论证）。

## 0. 定位与哲学

- 根治**问题 A**（改一行 → 全量重编 + 链接 5-8 分钟）：拆 workspace 后按 crate 增量/并行编译、测试二进制小型化、dev-deps 随域下放。
- **问题 B**（低配机冷编译）不解决——拆分对冷编译无收益（crate 边界还有轻微元数据开销）；仅 README 补预期 + 依托既有 CI rust-cache@v2。
- **一次买单**：终态蓝图本文档一次定死、执行零返工、同一批文件绝无二次翻搅；≠ 不可中断的瀑布。中断仅由同事冲突协议触发，恢复后零返工。工期现实区间 **2-6 周**（Cargo 串行铁律 + 热区错峰决定上限；预估 ~55-65 commit）。
- 编号 plan34（plan33 已被 plan32 尾注预留聚类方向）。
- 铁律全程：Cargo 串行（同时刻 1 个 cargo）、内存双向门（≥10GB 且 ≥需求+余量）、禁全量 `cargo test --lib`、禁 git reset/checkout/restore、动文件前双查（git status + tasklist 查空两次）。

## 1. 现状基线（S0 实测）

- 单 package `pks-db` 0.9.2（edition 2024 / rust 1.95），无 [workspace]；src/ 1617 文件 48 万行。
- storage/ 生产 11.3 万行 + 测试 17.1 万行；**storage 顶层趴着 394 个已挂载测试文件 + 74 个死文件**（见 §4）。
- 15 bins / 17 benches / 23 examples / 107 [[test]] 显式注册根 Cargo.toml；fuzz、plugins×2、scripts/gen_data 为 4 个 path 依赖包。
- 生产 pub(crate) **1032 处**（拆 crate 后需升 pub 的机械改动面，dep_map ⑤）。
- **生产环 17 对（机器复算）= 13 对真环 + 4 对伪影**，逐一甄别见 §2。
- storage 子目录与 Cargo feature 1:1（`storage/mod.rs:33-143`）——拆分 = 把 feature 门控翻译成 optional dependency。

## 2. 环治理（17 复算对 → 13 真环 + 4 伪影）

机器复算（dep_map ②）发现 17 对双向生产边，甄别结论：

| # | 环 | 真伪 | 甄别证据 |
|:--|:--|:--|:--|
| 1 | error ↔ storage | **真** | `src/error.rs:151,288` `BitcaskEngine(#[from] crate::storage::bitcask::EngineError)` |
| 2 | entity ↔ storage | **真** | `entity/schema.rs:7` `use crate::storage::binary_codec::pks_codec` |
| 3 | crypto ↔ storage | **真** | `crypto/sm3/hash.rs:228-239`、`sm2/gpu_verify.rs:36`、`sm9/sign.rs:290`（GPU 阈值探测收在 storage::gpu） |
| 4 | protocol ↔ storage | **真** | `protocol/audit_log.rs:40` CompactValue/Row、`request.rs:79` SagaStep |
| 5 | storage ↔ distributed | **真**(gate) | `storage/tiered_store/backends/rpc.rs:24-25` NodeRpcClient/NodeId（cfg(distributed)） |
| 6 | engine ↔ executor | **真** | `executor/paper_ops/drop_table.rs:168` 唯一反边 |
| 7 | engine ↔ auth | **真** | `auth/user_registry.rs:450,704,712` ensure_user_tables(&PksDb) |
| 8 | engine ↔ datafusion | **真** | `engine/mod.rs:73,222,251` TxnSessionRegistry |
| 9 | datafusion ↔ sql_compat | **真** | `sql_compat/handler.rs:111,209` PksSqlRouter::new |
| 10 | hooks ↔ distributed | **真**(gate) | `hooks/mod.rs:64` AckLevel 反向 |
| 11 | storage ↔ plugin | **真** | `storage/table/handle.rs:7` IndexPlugin、`auto_embed/plugin_adapter.rs:6` |
| 12 | storage ↔ config | **真** | `config/subconfigs.rs:7` DistanceMetric、`camal_tuner/params.rs:27` BitcaskParams 别名 |
| 13 | storage ↔ cache | **真**(弱) | `cache/ttl_bridge.rs:5`（自声明测试 shim 却参与生产编译） |
| 14 | datafusion ↔ storage | **伪** | storage→datafusion 仅 `pattern_cache_unit_test.rs`（死文件，未挂载） |
| 15 | engine ↔ storage | **伪** | storage→engine 全部在 cfg(test) 挂载的 round* 文件（挂载核实见 §4） |
| 16 | auth ↔ hooks / auth ↔ mcp | **伪** | auth→hooks/mcp 各 1-2 处均为 `//!`/`///` 文档注释（`auth/leader_dml_hooks.rs:6,44`、`auth/mod.rs:28`） |

## 3. 悬案裁定（S0 数据定稿，不再"待定"）

| 悬案 | 裁定 | 依据 |
|:--|:--|:--|
| columnar_store（3.9K） | **留 pks-storage** | 被引用主体是 storage 内部 51 处（pax_backend/planner/executor 列算子共享的列格式）；executor 仅 8 处、datafusion 3 处——搬走反而制造新环 |
| planner（1.2K） | **留 pks-storage** | 自身出边 protocol(9)/entity(7)/cache(6)——是存储层计划下推，非 executor 域；executor 引用仅 3 处单向 |
| storage 顶层 62 散装生产文件 | **分流四类**（见 §4 死文件/伪装者/测试归位） | dep_map 6.3 逐文件行数+引用表 |
| duckdb 依赖 | **无需隔离动作** | src 内唯一命中是 `mcp/admin/export.rs:349` 文档注释；duckdb 只在 benches（[[bench]] 门控 manual-bench）使用 |
| crypto_guard（643 行） | **随 pks-crypto crate** | 自身出边 crypto(29)/error(2)——本质是国密存储加密器，与 crypto 同生命周期；外部引用 executor 8/crypto 4/mcp 3/storage 2 全为类型引用，随 crypto 重导出即可 |
| agent_memory 同名双处 | **两处保留、各归其位** | `storage/agent_memory.rs`（AI 记忆存储引擎：TTL/BM25/Vector，依赖 storage::ttl）vs `executor/agent_memory.rs`（DSQP 操作算子：Observe/Subscribe/Remember/Recall，`use crate::storage::agent_memory` 单向依赖前者）——**不是重复实现，是存储层 vs 算子层的合法分层**；前者随域测试文件 `storage_agent_memory_tests` 归 pks-storage::ai，后者归 pks-executor |

## 4. 死文件与伪装者（S0 全量盘点，战役 S3 一并处置）

**74 个死文件**（storage 顶层 grep `mod <stem>;` 全仓零挂载，含 mod.rs 声明、#[path]、include! 三种形态核实）：
- 测试类 ~55 个：`round16~46_*`（约 30 个）、`cov_r7~r10_*`（4）、`crypto_field_bug_hunt`、`crdt_tests`、`common_tests`、`auto_embed_tests`、`camal_tuner_boundary_tests`、`storage_bitcask_*_tests`(6) 等——**历史轮次测试从未挂载编译**，与 origin-map（tests/bughunt/ 迁回任务）核对：不属 B2-1 迁回清单（B2-1 只迁 tests/bughunt/ 下已注册目标），S3 处置=逐个确认后归档或挂载，不与 B2-1 冲突。
- 调试工具类 ~9 个：`debug_actuate_errors`/`debug_filter`/`debug_graph_weight`/`debug_nan_fix`/`bitcask_debug_test`/`h1_debug_test` 等——实为 Cargo.toml 显式 [[bin]] 注册（dep_map ⑦），**不是死代码**，归 facade bins。
- 生产名死文件 3 个待人工复核：`compact.rs`（vector/hnsw 有同名 mod，但顶层 compact.rs 本身零引用）、`persistence.rs`（tiered_store 内有同名，顶层零引用）、`gpu_diag.rs`（仅注释提及）——S3 人工读后定删/定挂。
- 其余散件（`observer.rs`/`observe.rs`/`pipeline*.rs`/`ttl.rs`/`zone_map.rs` 等带跨域引用表者）按 dep_map 6.3 表随域归位。

**11 个伪装者**：`pattern_cache_unit_test.rs`(cache+storage 双份) 等 7 个 [[bin]] 注册调试工具（归 facade）+ 4 个真死代码（随死文件批处置）。

## 5. 测试归位与命名规范（定稿）

1. 后缀统一复数 `*_tests.rs`（保留 540 条 `mod xxx_tests;` 分文件惯例；不内联 mod tests）。
2. 删 round*/bughunt* 历史编号，按被测行为命名（如 `round33_saga_operations_boundary_tests.rs` → `saga_operations_tests.rs`）。
3. 位置：域内测试随 crate；跨域集成留 facade tests/；引用 executor/engine 的 13 个 storage 已挂载测试随消费 crate。
4. CI 按名引用的 9+1 个（db_stress/sqllogictest_runner/cold_tier_minio_test 等，ci.yml:348-516 + justfile:43）**保持原名**；tests/ 顶层 39 个无后缀者补 `_tests.rs` 并联动 107 条 [[test]] 改名（S6 合批，ci.yml 专门窗口）。
5. rename map 初稿已入 dep_map ⑧（216 个文件）；S3/S6 按引用复核后定稿归档 `docs/reports/rename_map_final.md`。
6. B2-1 余批（value_compress/bitcask 家族/cli×2/vector）与拆分合批执行；plan25 所有者确认后 origin-map 标注失效。
7. audit_archive 95 个冷归档不动；`check-test-ratio.sh` 每批验证继续过。

## 5b. 死文件处置原则（新增，S0 发现）

- 74 个死文件**不随拆分静默搬运**：S3 每域拆出时同步处置（挂载归位 / 归档 tests/audit_archive/ / 删除），处置决定记录在 rename map 终稿附表。
- 原则：测试类死文件优先**挂载恢复**（它们是写完从未编译的回归资产，符合 plan25 B2-1 精神）；调试 bin 保留 [[bin]] 注册随 facade；真死代码删除需 grep 引用+git log 溯源双确认。

## 6. 目标架构（一次定死，~26 crate + facade）

```
facade:  pks-db（保号：15+7 bins / 17 benches / 23 examples / 跨域集成 tests / ffi.rs / cli 全留根；
         全量 pub use 重导出 + `pub use pks_x as x` 模块别名 → 下游 cargo add pks-db 零感知）
L5 出口: pks-mcp(rmcp 隔离 26.2K) / pks-pgwire(pgwire 隔离) / pks-datafusion(13.5K) / pks-sql-compat(3.6K)
L4 组装: pks-engine(PksDb 装配 + 全部具体 hooks 插件 + ensure_user_tables 胶水)
L3 执行: pks-distributed(22.7K) / pks-executor(24K+cache 4.7K+execution 0.3K≈29K) / pks-auth(5.6K)
L2 存储/协议: pks-storage(PAX 核心 ~26K + columnar_store + planner) / pks-protocol(25.9K)
  optional feature crate（feature 1:1 = optional dep）：
    pks-vector(25.5K|vector-search) / pks-graph(8.2K|graph) / pks-spatial(rtree|spatial)
    / pks-learned-index(2.1K|learned-index) / pks-approx(1.2K|approx-query) / pks-matview(mat-view)
    / pks-ai(auto_embed + agent_memory 存储层 + text_dedup 相关|ai-native)
L1 独立引擎: pks-crypto(28K + crypto_guard 随迁) / pks-gpu(5.2K, naga build.rs 随迁)
             / pks-bitcask(16.9K, L0 行缓冲) / pks-fulltext(3K)
L0 契约:  pks-common(error 核心+zh_CN+entity+codec+下沉线上类型+lock_util+i18n ~12K)
         pks-obs(metrics/monitoring/net_guard*/k8s) / pks-hooks(trait+registry, 仅依赖 common)
         / pks-plugin-core(IndexPlugin+插件 ABI；解 sec-xinchuang 环，兑现 Cargo.toml:386)
```

- 统一规则：**每个能力 feature = 一个 optional crate**（feature 与 storage 子域 1:1）；微 crate（approx/matview）保留只因规则统一性。
- 治理：workspace.package(version 0.9.2/rust 1.95/edition 2024)/lints(cognitive_complexity=deny)/dependencies 版本收拢；成员一律 `publish = false` 仅发布 facade；[profile.*] 上移 workspace 根（release 的 strip=true 不动）；facade 对外 feature 名与 default 集不变（兼容 CI/docs.rs/下游）。
- 重依赖隔离记分卡：datafusion/duckdb(benches)/rmcp/pgwire/naga/object_store 各只出现一个 crate。
- **inherent 成本（明写接受）**：①crate 边界 pub(crate)→pub 可见性放松（1032 处，受控于 publish=false）；②低配机冷编译无改善；③CI rust-cache 一次性全失效重暖；④216 文件改名后 blame 噪声（rename map 缓解）；⑤语义回归验证深度依仗 CI 全量（本机禁全量 lib test）。

## 7. 执行战役（六段连续，环随批破）

| 段 | 内容 | 同批破环 |
|:--|:--|:--|
| **S1 骨架+契约** | [workspace] 骨架（fuzz/plugins/gen_data 挂靠）→ pks-common（error From 重分布 + entity/codec/线上类型下沉）→ pks-obs → pks-hooks → pks-plugin-core | #1 error↔storage、#2 entity↔storage、#12 storage↔config、#10 hooks↔distributed、#11 storage↔plugin |
| **S2 独立引擎** | pks-gpu（naga build.rs 随迁）→ pks-crypto（crypto_guard 随迁）→ pks-bitcask（B2-1 bitcask 家族合批）→ pks-fulltext | #3 crypto↔storage |
| **S3 storage/协议域** | pks-storage 核心（columnar_store/planner 留此）→ pks-protocol → 7 feature crate；407 顶层测试+74 死文件+94 round* 同批分流处置 | #4 protocol↔storage、#5 storage↔distributed、#13 storage↔cache |
| **S4 执行层** | pks-auth → pks-executor(cache/execution 折叠) → pks-distributed | #7 engine↔auth、#6 engine↔executor |
| **S5 组装+出口** | pks-engine(含具体插件) → pks-sql-compat → pks-datafusion → pks-mcp → pks-pgwire → facade 定型 | #8 engine↔datafusion、#9 datafusion↔sql_compat |
| **S6 收尾验收** | dev-deps 随域瘦身 + [[test]] 收缩与 tests/ 改名合批；三档 feature 全检；api-stability 零断裂；三指标 AFTER 对比归档；文档清扫（architecture.md 分层图/AGENTS.md 路径/README 冷编译预期 + grep 陈旧路径门）；rename map 终稿归档 | — |
| **S6 尾巴清账（2026-08-27，20260825-todo 🟠-5）** | ① grep 陈旧路径门补落地：`scripts/check_stale_paths.py`（shim 清单 + 迁移位前缀守，挂 justfile `doc-check`）；② fuzz/plugins×2/gen_data 四子包 **exclude 裁定**：S1 骨架行曾列「挂靠」，实施时改为 exclude——fuzz 需 cargo-fuzz 工具链独立 target、plugins 两子包有独立发布节奏、gen_data 是 scripts 级代码生成器，挂靠会强制全 workspace 共担其 dev-deps 编译税（S6 dev-deps 瘦身目标冲突），维持 exclude 属有意决策非遗漏；③ `_tests_tests.rs` 双后缀 38 文件收敛（S2 批改名脚本对已带 `_tests` 文件重复拼接的 bug 遗留） | — |

## 8. 每批验证门（DoD）

① `cargo check --lib`（巨石期）/`cargo check --workspace`（拆分期）绿；② 被触碰域单元测试 `--test-threads=2` 过；③ 三档 feature 抽查（default / no-default / 单 feature，S1 起）；④ check-test-ratio.sh 过；⑤ 生产环计数复跑 dep_map（S3/S5 里程碑必须 = 13→逐步递减→0）；⑥ S6 终检：api-stability 零断裂 + 三指标 AFTER 达标。

## 9. 关键技巧与风险对策

- **别名迁移**：整目录搬 `crates/pks-x/src/` + 旧位 lib.rs `pub use pks_x as x;` → 全库 `crate::x::` 零改动；crate 内自引用文本重写（storage 实测 598 处/563 文件）+ rustfmt；改名+移动同批保 git rename 检测。
- **pub(crate)→pub**：按 dep_map ⑤ 清单机械改，成员 publish=false 受控。
- **同事 WIP**：plan34 内建所有权分区（crate→执行窗口）；热区（mcp/auth/distributed/Cargo.toml/ci.yml）动前所有者点头 + tasklist 查空两次错峰；**B2-1 合批确认单是战役启动前置条件**。
- **feature unification**：--workspace 测试统一拉高 feature（测试态编译量上升），用 per-crate 测试纪律 + 三档抽查控制；edition 2024 → resolver 已是 v3。
- **宏**：`#[macro_export]`（secondary_index 1 处）随 crate 迁移同步调用点；docs.rs metadata 留 facade。

## 10. 三指标 BEFORE 基线（S0 实测，2026-08-23）

> AFTER 测量（S6）须同口径同机器。环境：CARGO_BUILD_JOBS=4，共享 target（D:/pks-cache），空闲内存 ~30GB。

| 指标 | BEFORE 实测 | 备注 |
|:--|:--|:--|
| 冷 `cargo check --lib` | **不实测**，锚点引用 [`build_profile_report.md`](../../benches/reports/build_profile_report.md):53 = **5m28s**（2026-08-20 清缓存实测） | 本次不清缓存——共享 target 是同事的增量状态，清空属破坏性动作 |
| 暖态 `cargo check --lib` | **3m51s** | 兼 0a（debug=line-tables-only）验证门：绿 Finished |
| touch 单 storage 文件 → 增量 `cargo check --lib` | **4.5s** | check 是 metadata 级增量，很快——**check 不是问题 A 的痛点所在** |
| touch 单 storage 文件 → `cargo build --lib` | **2m12s** | **问题 A 实证**：改一行 = 全 crate codegen 2 分钟起步（48 万行单 crate 不可增量切割） |
| 单 [[test]] 目标构建（--no-run） | **受阻于同事 WIP**：`pax_table_write.rs:2036-2046` cfg(test) 路径 5 错误（文件 git status ` M`，同事编辑中，非本 plan 引入）。部分证据：单 test 目标触发 **501 构建单元**（criterion/loom/proptest 等 dev-deps 全家桶可见），53s 时仍在编 dev-deps 未触及 lib | S6 补测口径：`cargo test --test <t> --no-run` 计时 + 测试二进制 .exe 体积 |

结论：问题 A 的定量画像 = **build/test 的 codegen+链接**（2m12s/次 + 单 test 501 单元），check 增量无恙——拆分收益验证应以 build/test 口径为准，这也修正了本 plan 早期"check 慢"的模糊表述。

## 11. 永不二次拆分清单

pks-vector / pks-crypto / pks-protocol / pks-executor / pks-storage 内部不再细拆（25K 级单 crate 是 datafusion/tokio 子 crate 正常体量）；新能力一律 feature→optional crate 规则处理。

## 12. 战役启动前置条件

1. plan25 所有者签字：B2-1 余批（value_compress/bitcask 家族/cli×2/vector）与 S2 bitcask 批合批执行。
2. 各 crate 执行窗口的所有权分区表过一遍 git status 活跃域（当前热区：dashboard/mcp/auth/distributed）。
3. Cargo.toml / ci.yml 的协调窗口（S0 的 0a 已确认窗口；S6 的 [[test]] 收缩需另约）。

## 附：S0 交付物清单

- `scripts/dep_map.sh`（测绘脚本，纯 grep，复跑无损）
- `docs/reports/dep_map_report.md`（两级矩阵 + 17 环甄别数据 + 6 悬案裁定数据 + 74 死文件/伪装者核查 + rename map 初稿 216 条 + pub(crate) 1032 处分模块）
- `docs/plans/plan34-workspace-crate-split.md`（本文档）
- 根 Cargo.toml `[profile.dev] debug = "line-tables-only"`（0a，独立 commit 素材）

## 附：S1 落账记录（2026-08-23）

| commit | 内容 | 破环 |
|:---|:---|:---|
| `6ad52895` | entity 域迁入 pks-common（15 文件 git mv + 原位 re-export）+ postcard skip_serializing_if 修复（FieldDef::max_length，非自描述格式陷阱） | #7 |
| `44543220` | AckLevel 下沉 pks-common::types + pks-hooks 前置① | #10 |
| `58706e1c` | WalEntry/WalOpType/LSN newtype 族下沉 pks-common::wal | — |
| `fcc641a8` | Principal + CURRENT_PRINCIPAL task-local 下沉 + **pks-hooks crate 诞生**（PksHook trait + HookRegistry，仅依赖 common） | — |
| 同事 `c169d63c` | 工作区全量入库（收走 value/decimal 下沉批，注明 plan34 配套） | — |
| `0760ae4f` | **pks-plugin-core crate 诞生**（Plugin/PluginRegistry/能力 trait 契约层）+ Any 通道 trait 反转；storage_config.rs（BitcaskConfig/CamalParamsCache）下沉 | #4（#12 方向） |
| `8f9711a0` | 批 B：io_util 下沉（fsync 范式 5 函数，原位薄 re-export）+ Embed 三类型下沉（TableEmbedConfig/EmbedCacheConfig/EmbedFallbackConfig）；EmbedGlobalConfig 因八字段引用留守 EmbedServiceConfig 留根包 | #1 方向 |
| `d9fdcb72` | tests/ 四目标编译修复（with_defaults→registry_defaults ×11 + Dsqp/SmCrypto 默认 PluginExt）；运行失败 6 项全部归因 pre-existing | — |
| `6c1437be` | **pks-obs crate 诞生**（metrics/net_guard×2/monitoring×7/k8s，仅依赖 common+tracing/chrono）——S1 四契约 crate 收口；随迁复活 metrics_tests 死文件并修 uptime 整秒截断断言 | — |

S1 关键裁定（执行中定稿）：
- **StorageBackend trait 不下沉**：签名引用 ColumnarChunk/RangeHint/SealedRegionMeta/Transaction 等 storage 内核类型（试下沉 E0425×17 后回退，mod.rs 从 HEAD 字节级恢复）；trait 随 pks-storage 留根包，§6 蓝图相应修正。
- **Any 通道取代 blanket extension trait**：dyn `Arc<dyn Plugin>` 上无法恢复根包 trait 对象（E0277），改 `Plugin: 'static` + `as_storage_engine_any()`（契约层默认 None）+ 根包逐型 downcast；PluginExt 逐型 impl（Bitcask/Pax/RTree），PluginRegistryExt 保工厂方法调用面零改动。
- pre-existing 测试失败归因（不入本批）：embedding 域 9 失败（同事 i18n 批改文案未同步断言）、plugin_integration 5 失败（count 硬编码 4 vs spatial 在 default；open_with_config 硬编码 pax 无回退，HEAD 同构）。

S1 剩余：无——**S1 收口完成（2026-08-23）**。四契约 crate（pks-common/pks-hooks/pks-plugin-core/pks-obs）全部落地；破环 #7/#10/#4 已收，#1/#6/#12 方向性破除（类型下沉）；pre-existing 失败台账：embedding 9（i18n 文案）、plugin_integration 5（count 硬编码 + open_with_config 硬编码 pax）、tests/ 6（F2a 默认引擎改 pax 与 spatial 进 default 未同步断言）——全部有 commit 级归因，留 S6 清算。下一步：S2 独立引擎（pks-gpu → pks-crypto → pks-bitcask → pks-fulltext，破环 #2）。

### S2 战役（独立引擎，#2/#3 破环）

| commit | 内容 | 破环 |
|:---|:---|:---|
| `36763be8` | **pks-gpu crate 诞生**：src/storage/gpu 22 文件整域 git mv（Vulkan 管线/GpuExecutor 路由/动态阈值/RL 调优）+ naga build.rs 与 9 个 .comp shader 随迁；SM 面（batch_sm2/sm3/sm9 + CPU fallback）留根包 sm_api_gpu.rs；根包 shim 薄 re-export，crypto 9 处热路径引用零改动 | **#2 收**（gpu 域不依赖 crypto，单向化） |

S2-1 关键裁定（执行中定稿）：
- **SM 面与 GPU 域分离**：#2 环实态 = crypto→gpu 9 处热路径（阈值/检测/批量计算入口）+ gpu→crypto 仅在 CPU fallback 内。破法：GPU 域（Vulkan 管线，sm_gpu.rs/sm3_gpu.rs 均不依赖 crypto）整迁 pks-gpu；SM 计算入口 + CPU fallback（依赖根包 U256/Sm2Curve/Fp/Sm3Hash，orphan 方向性不可下沉）留根包 src/storage/gpu/sm_api_gpu.rs，经 shim `crate::storage::gpu::` 原 API 面供 crypto 调用——单向化成立。
- **pks-gpu 非 optional**（修正蓝图直觉）：历史语义 gpu 模块无条件编译（crypto 侧 9 处引用不 cfg 门控，gpu-off 时 is_gpu_available() 返回 false），故 pks-gpu 为普通依赖，`gpu` feature 仅经 `pks-gpu/gpu` 控制 ash/Vulkan 面；根包 ash 直接依赖删除（用点全随迁）。
- 验收六棒全绿：check -p pks-gpu 关闭面（9 dead-code warning 历史同构）+ gpu 面（tree 确认 ash 激活）+ check --lib + gpu-off 全开面 + pks-gpu 31 测试 + 根包 gpu 域 127 过 0 挂；tests.rs 随迁复活挂载（原死文件）；encode_i64_ordered 迁移时即死（HEAD 零引用核验）标注保留。



| `7120f273` | **pks-crypto crate 诞生**：src/crypto 113 文件 22.9K 行整域 git mv + sm_api_gpu 随迁（#2 终态：pks-crypto → pks-gpu 单向）；5 跨域测试留根（S3 随 crypto_guard 归位）；6 feature 门控随域接线（manual-bench/test-vectors/sm4-*/sm2-pki 根包纯转发，der/pem 挪入）；4 死文件复活 + 3 过时断言修齐（🟡-18.68/A-71/Solinas） | #2 终态 |

S2-2 关键裁定（执行中定稿）：
- **sm_api_gpu 随 crypto 迁入**：S2-1 时 SM 面留根包是 orphan 方向性约束（CPU fallback 依赖根包 crypto）；crypto 域整体独立后约束自动消解，sm_api_gpu.rs 归位 pks-crypto，storage::gpu shim 改双跳转发（pks_gpu::* + pks_crypto::crypto::{batch_sm*}）。
- **feature 泄漏接线**：6 个 cfg 门控点随域迁入但 feature 声明留根包（拆分即静默失效）——根包同名 feature 改纯转发修复；sm4-aesni 零用点（死 feature）不动；sm2-pki 面历史上从未编译绿（Cargo.toml 注释"待完成"佐证），一行修绿（Zeroizing deref）。
- **死文件复活显形 3 处过时断言**（同 S1 uptime 先例）：fp 零逆元（🟡-18.68 有意 panic vs 死文件期"不崩溃"）、SM4 仅 IV 密文（A-71 随机 IV 重构 vs 死文件期固定 IV 格式）、SM2 Solinas（手写 limb 常量 2^256-2 是未约简输入，改 sub_mod 构造）——全部修断言对齐现行语义，不回退实现。
- pre-existing 台账：crypto-gm off 面 3 处 E0433（auth/user_registry.rs:205,752 + mcp/admin/users.rs:417 引 sm3 无 cfg 门控，2026-08-23 plan31 R2.1 两提交 40ba3856/05365150 引入）——auth/mcp 为同事热区，不代拍修复语义（sm3 off 时 API key 哈希应有降级路径），留 S6 或热区所有者处理。

| `aeb5dc51` | **pks-fulltext crate 诞生**：bm25（index/rrf/predictor）+ tokenizer 14 文件纯算法域 git mv；hybrid/tests/bench 留根（HybridSearcher 硬依赖 vector 域，S3 随 pks-vector 归位）；lock_util 下沉 pks-common | — |

S2-4 关键裁定（执行中定稿）：
- **hybrid.rs 留根**：HybridSearcher 直接持有 `VectorStore`（struct 非 trait，vector 域 170 文件 37K 行）——bm25 域整体迁走后 hybrid 成为唯一跨域桥接件，与 tests.rs（引 hybrid）、bench 双死文件（mod 声明 a5d08012 已删）同留根包 src/storage/bm25/，S3 随 pks-vector 归位时收编。
- **lock_util 下沉 pks-common**（S1 预期项补账）：54 行纯原语 3 函数零依赖，tokenizer/adaptive 8 处引用驱动；根包 src/lock_util.rs 薄 re-export。
- pre-existing 台账（3 处，全部实现早于断言、断言未同步，本批零改动两文件）：round27_tokenizer ×2（035344d6 07-04 下划线定分隔符 vs 69bdffff 08-13 断言保留）、plan0_bm25 df=0（A46 query expansion 扩展词命中已索引词 vs e326611c 07-13 断言）。

S2 剩余：**S2-3 pks-bitcask 外部阻塞**——B2-1 合批确认单（bitcask 家族迁回+归位+去前缀与 S2 批合批执行）需 plan25 所有者签字，战役启动前置条件未满足。S2 已完成三批：pks-gpu（36763be8，#2 破环）/ pks-crypto（7120f273，#2 终态）/ pks-fulltext（aeb5dc51，lock_util 下沉）。bitcask 签字后随时可插队执行（bitcask+bitcask_backend+camal_tuner ≈16.9K 行画像已在 dep_map_report）。

### S3 战役（存储/协议域 + feature crates）

执行序修正（2026-08-23）：蓝图原序 c(storage 核心)→b(protocol)→a(feature crates)；因 pax_backend/pks_backend 为同事 WIP 活跃热区（S3 画像时 git status 实锤），改为 **a → b → c**：feature crates（vector 先行）→ pks-protocol（同事脏面仅 4 个测试文件，可叠加）→ pks-storage 核心（等同事批落账）。

| commit | 内容 | 破环 |
|:---|:---|:---|
| S3-a1 | **pks-vector crate 诞生**：vector 全树（170 文件）+ diskann（1843 行）+ quotient_filter + hnsw_persist 五体同批 git mv；根包 4 shim 薄 re-export；S2-4 留根的 hybrid.rs/tests.rs 随本批收编归位 | — |

S3-a1 关键裁定（执行中定稿）：
- **diskann 与 vector 双向耦合同批并入**：vector→diskann 7 处（VectorStore 持 DiskAnnIndex 等）+ diskann→vector（DistanceMetric/distance），拆两 crate 必成环；quotient_filter + hnsw_persist 生产消费者仅本域与 executor::vector_ops，同批并入。DistanceMetric 已在 pks_common（S1 下沉）零工作。
- **hybrid.rs 收编兑现 S2-4 预告**：HybridSearcher 硬依赖 VectorStore 的阻塞随本批消解，hybrid.rs + tests.rs 随域迁入 pks-vector；bm25 shim（S2-4 根包壳）同步收缩。
- **feature 泄漏第二例（S2-2 同款，双向接线修复）**：`svfusion/types.rs:152` `cfg(gpu)`（detect_gpu/Vulkan 一致性测试）与 `hnsw/search.rs:52` `cfg(neon)`（ARM NEON 内核）门控点随域迁入但 feature 声明留根包——pks-vector 补声明 gpu/neon feature，根包同名 feature 改转发（gpu = ["pks-gpu/gpu","pks-crypto/gpu","pks-vector/gpu"]；neon = ["pks-vector/neon"]）。复活测试 test_detect_gpu_matches_vulkan_availability 补测通过。
- **pub 提升面三处**（根包消费所需）：transql `mod inference` pub(crate)→pub；VectorStore `router/metadata` 字段 pub；VectorEngineRouter `hnsw` 字段 pub。
- **跨域测试回迁根包 5 件**（引 engine::PksDb/根包域）：vector_engine_vector_persist_tests 等，改 crate::storage:: 路径形态。
- pre-existing 台账（2 笔，本批零语义改动，字节级 diff 核验）：
  - `diskann_build_multiple_search_topk` 失败（diskann_index_tests.rs:187，确定性复现 3/3）：断言 PQ 近似搜索 top-1 精确性（期望距离 0 的自身向量），但 `DiskAnnIndex::search` 是 PQ 近似（无精确重排，rerank 需显式调 search_and_rerank）。时间线：测试引入 e326611c 07-13，search 实现自 b561cd42 07-02 未变，其后唯一触碰 078529ba 08-10 对 diskann 纯插 34 行注释（grep 核验零代码行）——实现早于断言、断言过度，与 tokenizer/bm25 同构。
  - `svfusion engine.rs preprocess` dead-code warning：🟠-18.59 修复将归一化逻辑内联进 search 后遗留孤儿方法，全工作区零调用点。
- 验收成绩单：check -p pks-vector 全 feature 面绿 + 关闭面绿；check --lib 绿（32.81s）；pks-vector 284 测试全绿 + 复活 gpu 测试 3 绿；根包 vector 267 全绿 + quotient 121 全绿 + diskann 97（96 绿 + 1 pre-existing）+ svfusion 22 全绿。

| S3-a2 | **pks-graph crate 诞生**：graph_rag/graph_store/graph_stream/kg_reasoner 四模块 + auto_embed + embedding_impl 整域 git mv；ColumnValue 下沉 pks-common；pks-vector/pks-graph 修正为非 optional（历史语义=始终编译） | — |

S3-a2 关键裁定（执行中定稿）：
- **graph_rag 生产依赖显形（画像盲区修正）**：`super::super::vector::VectorStore/graph_gnn_rag` + `super::super::bm25::RRF` + auto_embed（embed_manager 字段）——grep `crate::` 形态画像漏了 super 形态。修法：pks-graph 依赖 pks-vector(features=vector-search)+pks-fulltext，5 处路径改写；auto_embed（1067 行，plugin trait 已在 pks-plugin-core）+ embedding_impl（云厂商 HTTP 插件，executor 生产消费）连坐迁入。
- **ColumnValue 下沉 pks-common**（S1 线上类型先例第二例）：graph_store 唯一外部依赖是 columnar_store::ColumnValue（3 处浅用：props 存储 + 5 getter）；columnar_store 本体（3888 行）消费者遍布根包留 S3-c。下沉面：enum 28 变体 + as_i64/as_f64/as_str/as_bool/as_bytes/is_null/is_numeric；columnar_store 原位 `pub use pks_common::column_value::ColumnValue;` 全库零改动。
- **pks-graph 与 pks-vector 修正为非 optional**（S3-a1 遗留补账）：no-default 关闭面抽查暴露历史语义矛盾——`auto_embed`/`vector` 注释明写"始终编译"（config 层依赖 EmbedGlobalConfig/DistanceMetric），optional 依赖使关闭面 E0433 断裂。修法对齐 pks-gpu 先例：普通依赖 + 根包 feature 纯转发门控重子模块。
- **query_immutable pub 提升**（E0624）：executor/kg_ops.rs 跨 crate 访问 kg_reasoner pub(crate) 方法。
- **remote-embed 死面显形 5 处**（S2-2 sm2-pki 同款）：from_config 参数 `_config`（下划线）与体内 `config` 引用不匹配，该 feature 面历史从未编译绿；一行修绿（去下划线）。reqwest 规格逐字对齐根包。
- pre-existing 台账（3 笔）：① edge_props 死字段（f84f8085 07-31 诞生即死，git grep 零消费者，crate 化后 dead_code warning 显形，同 S2-1 encode_i64_ordered）② embedding 9 测试断言漂移（c169d63c 08-23 i18n 英文化改消息 "不支持"→"does not support"，断言 contains("不支持") 未同步）③ hash_collision_attack_tests::attack_repeated_pattern_keys sum overflow（hash.rs 与测试 08-13 后零改动，本批零触碰 bitcask）。
- 外部阻塞插曲：根包门曾被同事 WIP E0382（pax_backend/backend_impl.rs:187 borrow 错）挡住 13 分钟，同事 01:18 自行修复（key_existed 快照），未代修热区。
- 验收成绩单：check --lib 绿（默认+remote-embed+no-default 三面）；pks-graph crate 236 测试全绿 + remote-embed 面绿；根包 graph/kg 过滤 253 全绿 + auto_embed 132 全绿 + embedding boundary 9 全绿。

S3-a 段收口裁定（2026-08-24，a3~a7 五批窗口期定稿；a3~a5 已于同日验收销账 + commit `dd01c674`/`b1285d1e` 落库）：

| 批 | 内容 | 状态 |
|:---|:---|:---|
| S3-a3 | **pks-spatial crate 诞生**：rtree（1989 行 7 文件）整域 git mv；画像极干净（零外部域依赖，仅 serde+tempfile-dev）。根包 rtree/mod.rs shim；`spatial = ["dep:pks-spatial"]` optional 语义保真（消费者 executor/spatial_ops、plugin/index_impl 均在 cfg(spatial) 门内） | 手术完，验收押后 |
| S3-a4 | **pks-learned-index crate 诞生**：learned_index.rs（顶层散件）+ learned_index/ helpers + learned_index_pla 全家（~4.9K 行）整域 git mv。唯一跨域依赖 pla.rs→vector quake_adaptive（QueryWorkloadPredictor）——同 S3-a2 模式依赖 pks-vector(vector-search)。round51/65 测试回根；`learned-index = ["vector-search","dep:pks-learned-index"]` | 手术完，验收押后 |
| S3-a5 | **裁定反转：approx 留根**。画像显示 approx_query_cache api.rs 的 put() 签名即根包协议类型（observer ObserverSystem + protocol OrderBy/Pagination），trait 反转手术收益（1.3K 行）不配成本。**仅 ChangeEvent 下沉 pks-common**（change_event.rs，36 行纯数据 8 处全域消费者），protocol/event.rs 原位 re-export | 手术完，验收押后 |
| S3-a6 | **裁定：matview 留根**。依赖面=observer（签名耦合同 approx）+ pks_backend::CompactValue（common 已有，但 observer 耦合主导）+ engine/executor view_manager 状态部件——与 approx 同为"observer 系统协作件"，归 S3-c storage 核心批统一处理 | 不动 |
| S3-a7 | **裁定：ai 域留根**。蓝图原案 auto_embed+agent_memory 已萎缩：auto_embed 随 graph 迁走（S3-a2），agent_memory 双处（storage 115 + executor 432 行）深耦合 protocol DsqpRequest/Response + distributed CdcStream——归 S5 pks-engine/pks-protocol 批 | 不动 |

S3-b pks-protocol 画像定稿（2026-08-24，纯文件工作完成）：
- 域体量：63 文件 25.9K 行；根包消费面 222 文件。
- 依赖拓扑四点：①error/entity 已在 pks-common 零工作 ②audit_log.rs（1486 行）引 StorageBackend trait + PaxBackend 实例 + io_util ③request.rs 引 saga::SagaStep + pipeline::PipelineStep ④config::AuditConfig 2 处 + crypto::sm3 1 处。
- **执行序裁定：S3-b 阻塞于热区**——核心解法 = StorageBackend trait 下沉 pks-common（pks_backend/mod.rs:430，999 行文件核心 trait，pax_backend 同事热区实现它）+ SagaStep/PipelineStep 类型下沉（saga/types.rs 56 行 + pipeline.rs 162 行中纯数据段，蓝图既定项）。动 pks_backend/mod.rs 必须等同事批落账，与 S3-c 同窗口。
- ChangeEvent 下沉（S3-a5）已为 S3-b 预清了一块（event.rs→common）。

S3-b 类型/trait 下沉手术（2026-08-24 凌晨，同事 bench 执行期窗口完成，验收待 cargo 窗口）：
- **预清两笔**：saga_types.rs（SagaStep/SagaResult/SagaStepResult，56 行字节级平移）+ pipeline_types.rs（PipelineStep 全家 + WhenCondition 求值器 275 行 + PipelineExecutor 薄构造器）下沉 pks-common；原位 saga/types.rs、pipeline.rs、pipeline_condition.rs 改 re-export shim（executor/pipeline 的 `self as pipe` 别名形态与 saga executor 的 `super::types::` 形态全覆盖）。
- **主手术：StorageBackend trait 下沉**——pks_backend/mod.rs:430-999 trait 块（66 方法 570 行）平移至 pks_common::storage_backend；画像证明默认体只引 crate::error（34）+ crate::entity（1），零 cfg 门控。连坐三笔：①CamalParamsCache 改引 crate::storage_config（已在 common）②Transaction/TransactionStatus（29 行纯数据）下沉 common::transaction ③SealedRegionMeta + RangeBound/NumericOrStr/RangeHint（剪枝提示族 48 行）随迁。mod.rs 999→388 行，原位三段 re-export，35 消费文件零改动。
- 静态核验：新模块非注释 crate:: 引用仅 {error,entity,value,transaction,storage_config}；trait 使用的全部类型名（9 种）逐一验证 resolved；方法数 66 一致。
- **验收销账（2026-08-24 晨，bench 05:50 结束后窗口）**：check 抓出静态盲区 3 处（ColumnarChunk 词序陷阱、utils:: 相对路径、SmallStr/HashMap/Value import）+ 连坐面 2 笔（ChunkColumn/ColumnarChunk ~300 行、VarLenBuffer 含手写 Deserialize）+ values_to_compact——全部迁入 storage_backend.rs（1096 行）。验收成绩单：check -p pks-common 绿零警告；根包 check --lib 绿（37.58s）；saga 32 + pipeline 157 + pks_backend 41 + columnar_store 177 全绿。commit `5a513404`。另：同事 WIP pax_backend/tests.rs:564 一行叠加修复（SmallStr::new 返回 Option 补 .unwrap()，解 lib test 编译堵，不涉语义）。mod.rs 终态 999→89 行。
- **S3-b 剩余主体**：pks-protocol crate 本体（63 文件迁移）需 protocol/ 同事脏文件落账后同窗口做；config::AuditConfig + crypto::sm3 两点小依赖随后。

当前验收欠账（bench 占机押后）：pks-spatial/pks-learned-index check+测试、ChangeEvent 下沉的 check --lib、S3-a3~a5 三批 commit。窗口到达后顺序：①check -p pks-spatial ②check -p pks-learned-index ③check --lib ④根包 spatial/learned 过滤测试 ⑤分批 commit。

S3-a3~a5 验收销账（2026-08-24 凌晨验收窗口，bench 结束后）：
- pks-spatial：check 绿 + 43 测试（1 失败 = rtree persist 断言 contains("过短") vs 消息已英文化 "file too short"，c169d63c 08-23 i18n 批漏改断言，pre-existing 台账第 8 笔，同 embedding 9 处病根）。
- pks-learned-index：check 绿 + 131 测试全绿。
- 根包：check --lib 绿；rtree/spatial 过滤 6 + learned_index 过滤 36 全绿；pks-common 187 全绿 + ChangeEvent 消费面 57+1。
- **意外插曲（已修复）**：S3-a3/a4 的 27 个 git mv 暂存被同事 02:12 dashboard commit `66eaba30` 搭车带入（无路径 git commit 打包 index），该提交缺 shim/Cargo.toml/storage 配套，HEAD 树编译断裂。`dd01c674` 补齐全部配套修复断裂（rename 历史无损，坏事变好事：mv 主体提前落库）。
- 另：误跑一次 `git stash push --keep-index` 后立即 pop（RC=0）——核验无损（冲突标记扫描零、3 关键文件在、同事 stash@{0} 未动），事故根因同上（暂存被搭车带走、pop 只还原未暂存部分，视觉上"暂存消失"）。
- **mcp_dsqp_routing_attack_tests 6 失败台账（2026-08-24 晨归因闭环，临时诊断测试实测拿到真实 Err）**：delete_with_empty_filters / delete_with_specific / insert_ttl×2 / nosql_ne×2——真实错误 = `authorization denied: anonymous lacks permission on test for Insert`（dispatch_guard.rs:131 Deny 分支）。**根因链**：①`614c28b0` 08-11 BATCH17/18 把 public 角色改为匿名仅 Select（fail-closed 安全策略，注释明说"原全 CRUD 是安全漏洞"）②`d21e53fa` 08-11 authorize() 接入 execute_dispatch ③open_memory 全链注入 RbacAuthorizer（engine/mod.rs:201）④测试 08-13 成稿（`a5d41460` fmt 批仅保证编译绿），断言匿名 DML 成功 → **自诞生即注定红**。query 放行（Select 白名单）解释了"query 正常返回 0 行、insert/delete 全 Err"的失败形态。与同事 pax WIP 无关（此前嫌疑排除）。**修复需语义裁定**（归 mcp/auth 热区所有者或 S6）：测试面注入授权 principal（scope_with_auth super_admin）或 builder 免注入授权器；产品面裁定嵌入式 open_memory 默认是否该挂全链 RBAC。不代拍。

S3-c pks-storage 资产清单（2026-08-24 夜间画像，只读盘点）：
- **pks-storage 主体**（等热区落账后迁入）：pax_backend 13.0K（蓝图 11.6K 已过期，同事活跃增长中）/ pks_backend 2.1K / wal 1.3K / region 1.0K / gc_worker 1.2K / saga 387 / pax_compress 1.5K / pax_incremental 0.9K / tiered_store 2.1K / filter_optimizer 1.1K / secondary_index 0.4K / field_index 0.3K / table 0.1K / storage_strategy 0.4K / secure_record 1.0K / sandbox 0.2K / pipeline_core 0.7K / planner 1.2K / columnar_store 3.7K / binary_codec 0.7K / alt_index 0.7K + 顶层散装生产件（adaptive_cache/aeris_filter/bloom/column_chunk_secure/compact/core/crdt/crdt_merge/io_util/observe/observer/pax_double_buffer/pax_parallel/persistence/pipeline/pipeline_condition/snapshot/text_dedup/ttl/value_compress/zone_map）≈ **33K**
- **S2-3 pks-bitcask**（B2-1 签字阻塞）：bitcask 20.1K + bitcask_backend 5.4K + camal_tuner 1.0K ≈ 26.5K（蓝图 16.9K 偏旧，bitcask 域含测试口径需核）
- **crypto_guard 归位 pks-crypto**（S2-2 遗留预告）：643 行 + 5 个留根跨域测试
- **留根裁定件**（本会话 a5-a7）：approx_query_cache 0.5K / approximate_query 0.8K / materialized_view×2 1.1K / agent_memory(storage) 0.1K / observer+observe 0.4K——observer 系统协作件，S5 归 engine 或随 storage 核心批 trait 反转
- **已 shim 完毕**：gpu/crypto(S2)、vector/diskann/quotient/hnsw_persist(a1)、graph 四模块+auto_embed(a2)、rtree(a3)、learned_index×2(a4)、bm25/tokenizer(S2-4)
- 处置件：debug_*/round*/cov_*（死文件/测试归位，随批或 S6）

### S4 战役（执行层，#13/#8 破环）

S4-1 pks-auth 画像（2026-08-24 晨，纯文件工作；热区状态：user_registry.rs 1 个同事 WIP 文件，1029 行最大件）：
- 域体量：13 文件 5462 行；根包消费面 55 文件（`crate::auth::` 引用）。
- **依赖拓扑（比预期干净得多）**：
  - `pks_common` 已就位：principal.rs/principal_context.rs 是 S1 下沉的 re-export 壳（principal_ctx 直接 use pks_common）。
  - `crypto`（sm9_auth/sm9_node，638+195 行）：`crate::crypto::sm9`——**依赖方向正确**（pks-auth → pks-crypto，L3 → L1 无环），crypto-gm feature 门控在 mod.rs:42-82。
  - `entity`（owner_stamp 512 行 1 处 FieldDef/FieldType）——entity 已在 common，迁后改 pks_common 路径。
  - `storage` 四处中**生产面仅 2 处**：identity_group.rs:159/315 是 `use crate::storage::StorageBackend`/`CompactValue`（load_from_storage/persist 系统表读写——**StorageBackend trait 已下沉 common，CompactValue 亦然**，S3-b 已预清！）；leader_dml_hooks.rs 的 `crate::storage::wal::WalOpType`（1 处，纯枚举匹配）。column_security/user_registry 的 storage 引用全在 #[cfg(test)] 区。
  - `protocol`（rbac 1 处 DsqpOperation + leader_dml_hooks 1 处 audit_log + column_security 2 处 DsqpResponse 生产面）：**这是唯一的硬耦合**——DsqpOperation/DsqpResponse 在 pks-protocol（S3-b 本体），audit_log 亦然。方向 auth→protocol 不成环（protocol 不依赖 auth），但要求 pks-protocol 先立或类型先下沉。
  - `executor`（column_security 2 处）**全在 cfg(test)**——测试随 crate 迁走时需回根或 mock。
- **执行序裁定：pks-auth 可在 pks-protocol 立起后立即动**（依赖链 auth→protocol→common 单向）；或者先把 DsqpOperation/DsqpResponse/DsqpRequest 三个协议枚举下沉 pks-common（它们是 serde 纯数据，与 ChangeEvent 同款手术）则 auth 完全解阻塞。**推荐后者**：约 200-300 行下沉换 S4 提前解锁，不赌 protocol 热区时间。
- 其余 S4 前置：#13 ensure_user_tables 挪 engine 侧（auth/user_registry.rs:450,704,712，同事热区内）；#8 drop_table.rs:168 EntityPersister trait 反转（executor 域）。

**#13 破环落账（2026-08-24，方案修正）**：实查画像远大于记账——接 `&PksDb` 的生产函数 **12 处非 3 处**（user_registry 9：ensure_user_tables/write_user_row/delete_user_rows/create_api_key_credential/create_password_credential/delete_credential_row/write_credential_row_direct/write_role_row/delete_role_row；identity_group 3：ensure_identity_links_table/link_identity/unlink_identity；另 engine/mod.rs 的 PksDb::link_identity/unlink_identity impl 转发）。**方案由"挪 engine 侧"改为"改签名 storage 抽象，函数留 auth"**——实查发现这些函数真正用的只是 `db.storage()`（ensure 系另需 `db.entity_graph()`），StorageBackend 已在 pks-common，改签名（`storage: &dyn StorageBackend` + ensure 系加 `entity_graph: &DashMap<String, EntityDef>`）语义等价且直接为 pks-auth 铺路。全库 26 调用点同步：engine 3（config.rs/builder.rs/mod.rs 转发层）/mcp admin 12/tests 13（auth 域内测试块 + plan31_user_mgmt_tests + mcp/admin/auth.rs 测试）。验收：check --lib ✓ / check --tests 955 目标 0 错 ✓ / auth::user_registry 7 绿 ✓ / auth::identity_group 9 绿 ✓ / plan31 单线程 7 绿 ✓（**--test-threads=2 并行时 2 红 = 共享全局 registry 串扰 pre-existing**，每测试 attach 不同 storage 到全局单例 epoch 互踢）/ ownership_rls_attacks 14/15（1 红 = tests/common/builder.rs list_tables 期望 1 实际 5——plan31 R2.1 系统表未跟改期望值，pre-existing，语义归 plan31 所有者不代修）。**顺手修**：identity_group::is_table_missing 补拍平口径匹配（`"table X not found"`，与 user_registry 同款——08-23 c169d63c 拍平清零引入的 pre-existing 红，git log -S 实锤测试 08-20 写于拍平之前）。**auth→engine 生产依赖归零**（余 3 处 open_memory 全在 cfg(test)）。

**协议类型族下沉（2026-08-24 晨，S4 解锁批，手术完待验收）**：operation（661 行，含 declare_dsqp_operations 文件内私有宏）/request（350）/response（221）/response_error（83）/response_error_code（178）/response_warning（37）/types（84）/response_batch（32）八文件 ≈1645 行整族下沉 `pks_common::protocol_types`（目录模块）。画像零意外：operation/types/error×3/warning 五文件零 crate 依赖（serde only）；request 的 saga/pipeline 引用 S3-b 预清已就位（改 common 内路径）；response 的 PksError 已在 common；batch 纯数据连坐。原位八文件全改 `pub use pks_common::protocol_types::x::*;` shim——`crate::protocol::DsqpOperation/Request/Response` 顶层路径经 mod.rs pub use 链零改动（全库 222 消费文件）。**auth→protocol 硬耦合就此斩断**（auth 引的恰是这三个类型 + audit_log；audit_log 待 S3-b 本体）。

**验收落账（2026-08-24）**：四错误两轮清——①E0277×3：request.rs `Option<Arc<str>>` filter_id 需 serde "rc" feature（pks-common Cargo.toml 补齐，根包同款）；②静态画像盲区再现：`impl FromStr for DsqpOperation`（operation_helpers.rs）与 `impl DsqpResponse` 扩展构造器（response_builders.rs，ok_with_pagination/ok_with_warnings/dry_run_result/explain_result）**孤儿/固有 impl 必须随类型同 crate**——E0117/E0116/E0599 三连暴露，两 impl 块整体下沉（FromStr→operation.rs 尾部、构造器→response.rs 尾部），原位两文件转空壳说明（mod 声明与外部路径不变）。验收门全绿：check -p pks-common ✓ / check --lib 0 错 ✓ / check --tests 955 目标全绿 ✓ / pks-common crate 测试 197 全绿 ✓。**顺手清偿 S1 破环#4 遗留债**：tests/engine_builder_tests.rs 两处 `PluginRegistry::with_defaults()` 旧关联函数 API → `registry_defaults()`（根包自由函数，Plan34 破环#4 迁移时漏改，check --tests 首查即暴露）。经验固化：类型下沉清单必须含**孤儿 impl/固有 impl/trait impl 三类连坐排查**（grep `impl.*for Type`/`impl Type {` 于全库），仅看类型定义文件会漏。

**S4-1 pks-auth crate 落地（2026-08-24，L3 执行层首个成员）**：11 实体文件（column_security/identity_group/owner_stamp/principal/principal_context/rbac/rls/session/sm9_auth/sm9_node/user_registry，principal 与 principal_context 主体本就在 pks_common 只剩凭证域与会话快照域）迁 `crates/pks-auth`，原位 11 个 `pub use pks_auth::x::*;` shim——全库 `crate::auth::` 路径零改动。依赖方向终态达成：pks-auth → pks-crypto → pks-gpu → pks-common 单向，零业务 crate 依赖。**三笔连带手术**：①leader_dml_hooks 先行挪 hooks 域（write_logger.rs，审计 logger 是 hooks adapter 设施，依赖 audit_log 进不了 auth）；②5 个跨 crate 集成测试回根 `src/auth/auth_domain_integration_tests.rs`（user_registry×2/identity_group×1/column_security×2——引用 PksDb/DsqpExecutor/BitcaskBackend 装配面）；③测试钩子 new_detached/set_data_for_test 去 cfg(test) 门（回根测试经根包构造独立实例）。**feature 面**：crypto-gm = ["pks-crypto/crypto-gm"] 转发（sm9_auth/sm9_node 门控）；根包 crypto-gm 同步加 pks-auth/crypto-gm。**两笔 pre-existing 债顺手清偿**（no-default 面历史断裂，git 考古实锤）：①user_registry 生产面 sm3 调用无门控（40ba3856 08-20 诞生即断）——credential_hash 双分支辅助（SM3/SHA-256，backup_ops 同款先例）；②mcp/admin/users.rs:417 同款直引——改调 user_registry::credential_hash。**验收成绩单**：check -p pks-auth 双面绿（default+crypto-gm）；pks-auth 测试 default 52 绿 + crypto-gm 67 绿；根包 check --lib 三面绿（default/no-default+distributed/check --tests 956 目标）；回根集成测试 5/5 绿；根包 auth:: 过滤 3 绿。

**#8 破环落账（2026-08-24，方案修正：挪模块替代 trait 反转）**：dep_map 原案记 drop_table.rs:168 "EntityPersister trait 反转"——实查该 trait **不存在**（grep 全库零命中，是 dep_map 给方案起的名），环实体即 `crate::engine::entity_persist::save_entity_graph` 这一个调用（executor→engine 唯一生产依赖）。而 entity_persist.rs（226 行）文件头自述"与 engine 主逻辑解耦"，依赖仅 pks-common（EntityDef/RelationGraph 均已下沉）+dashmap/serde/std，**零 engine 依赖**——挪模块优于 trait 反转：方向变 engine→executor（L4→L3 合法），trait 反转需改 DsqpExecutor 全部构造面，代价高无收益。执行：`src/engine/entity_persist.rs → src/executor/entity_persist.rs`（git rename 100%）；引用点 12 处同步——engine/mod.rs（mod 声明删+4 调用点）、drop_table.rs:168、engine_entity_persist_tests.rs（改 use 路径）、tests/ 5 个集成文件（engine_entity_mcp_boundary/entity_persist_bug_verification/execution_engine_boundary/round41×2）、coverage-tasks-lock.json D021（gitignore 本地锁，工作区改）。audit_archive 冷归档不动。**验收**：check --lib ✓ / check --tests 956 目标 0 错 ✓ / entity_persist_bug_verification 14/14 ✓ / engine_entity_mcp_boundary 54/56（2 红 = plan31 系统表 pre-existing 债同款：`__pks_credentials/__pks_roles/__audit_log/__pks_users` 预注册 vs 断言"新实例不应预注册任何表"写于 08-23 系统表引入前，语义归 plan31 所有者）/ drop_table×2 共 10 红 = 614c28b0（08-11 fail-closed）vs 测试写于 08-07 零 Authorizer，pre-existing 留档。**executor→engine 生产依赖归零**（余 3 文件 crate::engine 引用全在 _tests.rs）。S4-2 pks-executor 动工条件就此具备（#8 已破 + executor 域热区干净）。

**S4-2 域折叠落账（2026-08-24，cache/execution/planner 归位 executor）**：折叠动因——executor crate 化本体被 storage（194 处生产引用）+protocol（82 处）双阻塞（等 S3-b/S3-c 同事热区），但蓝图定义的 cache 4.7K/execution 0.3K 折叠可先行。**#3 破环前置发现**：折叠前查证发现 storage→cache 生产引用 7 处（planner_core.rs 的 `PlanCache<Value>`+`cache::fingerprint` 是环唯一实体）——直接折叠会造成 L2→L3 反向。dep_map 6.2 已裁定 planner 归 executor 域（生产引用者仅 executor），故 planner 挪移即破环：`src/storage/planner → src/executor/planner`（7 文件 1179 行）。三步挪移：cache 19 文件 + execution 2 文件（ffx 引擎）+ planner，全部 git rename 100%；lib.rs 两处 `pub mod` 改 `pub use executor::x`（全库 `crate::cache::`/`crate::execution::` 零改动）、storage/mod.rs `pub mod planner` 改 `pub use crate::executor::planner`（`crate::storage::planner` 零改动）、executor/mod.rs 加三声明。**依赖方向净变化**：storage→cache/planner 反向归零；executor 域就绪度大幅提升（cache/execution/planner 归位，crate 化时整目录随迁）。**验收**：check --lib ✓ / check --tests 956 目标 0 错 ✓ / lib 过滤小切片全绿——cache:: 154 + planner 43 + ffx 117 / 集成 round30_cache_boundary 22/22 + cache_ttl_bridge 2/2。执行序裁定：**executor 本体 crate 化仍须等 storage/protocol 立起**（194+82 处引用面），折叠批是"能先做的先做"，非 S4-2 完成。

**#11 破环落账（2026-08-24，挪模块第三例）**：dep_map 原案记"storage/tiered_store/backends/rpc.rs:24-25 改 RemoteNodeClient trait：storage 定义 distributed 实现"——实查 **RemoteNodeClient 不存在**（dep_map 幻影名第三例，前两例：#8 EntityPersister、#11 首记名），环体是 rpc.rs（130 行）对 `distributed::remote_backend::NodeRpcClient` + `distributed::types::NodeId` 的依赖（storage→distributed L2→L3 反向）。**消费面极窄实锤**：RemoteBlockPersistence 生产零构造（仅 builder.rs 文档注释提及）；serve_store_block/serve_fetch_block 零外部调用者；block RPC 两个方法在 NodeRpcClient 是默认 impl（grpc_node_client/PassthroughRpc/InMemoryRpc 均未覆写）——测试面仅 tests/cold_tier_rpc.rs 3 处构造。#8 同款裁定：挪模块优于 trait 定义反转——`backends/rpc.rs → distributed/tiered_rpc.rs`（git rename 100%），原位 `pub use crate::distributed::tiered_rpc as rpc` 兜底（`backends::RemoteBlockPersistence` 路径零改动，crate 化 pks-storage 时随行摘除）。**验收**：check --lib 双面绿（default + no-default+distributed）/ check --tests 956 目标 0 错 / cold_tier_rpc 3/3 绿 / **storage→distributed 生产引用归零**（余 re-export shim 本身 + persistence.rs 文档注释）。**#8/#11 双例固化经验**：dep_map 记的"trait 反转"方案多为画像期想象的解法名，执行时必须实查环体真身（grep trait 名零命中即幻影）；真身若为"单文件依赖对面域 2-3 个符号 + 消费面极窄"，挪模块到被依赖域是更优解（零 trait 面设计成本 + git rename 保历史）。

**S3-d pks-approx crate 落地（2026-08-24，L2 optional feature crate 第五员）**：approximate_query（采样聚合+HyperLogLog）+ approx_query_cache（查询指纹+二进制缓存+语义近似匹配）6 文件 1161 行迁 `crates/pks-approx`（feature: approx-query，optional dep 模式同 spatial/learned-index），原位 2 个薄 shim。**画像纯净实证**：全部 crate:: 引用仅 5 个符号——协议类型 4 个（OrderBy/Pagination/SortDirection 在 protocol_types、ChangeEvent 在 change_event——注意两者模块路径不同）+ ObserverSystem 1 处。**ObserverSystem 依赖经窄 trait 反转**（与 #8/#11 "挪模块" 相反的第四种破环形态）：`TableChangeNotifier` trait 定义在 pks-approx（`Box<dyn Fn(&ChangeEvent) + Send + Sync>` 回调签名），根包 impl 到 ObserverSystem（孤儿规则合法）。**踩坑三连留档**：①`impl Fn` 泛型参数不 dyn 兼容（E0038）→ 改 Box<dyn Fn>；②`&Arc<ObserverSystem>` blanket impl E0117（Arc 覆盖本地类型 + 外地 trait，双重外地）→ 删 blanket，调用点统一 `observers.as_ref()`（dispatch_post + 3 测试文件 5 处）；③两次 sed 交叉污染（先 as_ref 后回滚 & 把已改行叠成三个参数）→ 双重替换必须用 python 精确串替换 + 编译门复核。**验收**：check -p pks-approx ✓ / 根包 check --lib 双面 ✓ / check --tests 957 目标 0 错 ✓ / lib 过滤 approx 169/169 ✓ / misc_submodules 51/52（1 红 = c169d63c 08-23 i18n 批把 ffi.rs:266 错误消息改英文 "JSON parse error" 但断言等中文"JSON 解析错误"——pre-existing 不代修留档，语义归 i18n 批所有者）。

**S3-e pks-matview crate 落地（2026-08-24，L2 optional feature crate 第六员）**：materialized_view + materialized_view_helpers 两文件 576 行迁 `crates/pks-matview`（feature: mat-view，optional dep 模式），原位 2 个薄 shim。**ObserverSystem 依赖复用 pks-approx 的 TableChangeNotifier**（首个跨 feature crate 共享窄 trait 先例）：补 `unregister_change_observer`（默认 no-op——仅注册消费方可不实现），根包 ObserverSystem impl 同步补 unregister 转发。**签名裁定：&dyn 而非泛型**——matview 的 create_view/drop_view 观测者参数改 `&dyn TableChangeNotifier`（trait 已 dyn 兼容：Box<dyn Fn> 参数非泛型），调用点 `&Arc<T>`→`&dyn` 不自动强转，统一 `observers.as_ref()`（paper_ops 2 处 + 4 测试文件 30+ 处，多行实参形态 `&observers,` 独立成行需 python 正则二次收口——单行 sed 覆盖不到）。**依赖修正三笔**（跨 crate 陷阱清单再添）：once_cell 补 Cargo（GLOBAL_VIEW_MANAGER Lazy 静态）；CompactValue 在 `pks_common::value` 非 storage_backend（pks-auth 同款第二例）；ChangeEventType 在 `change_event` 模块非 protocol_types（ChangeEvent 族与 OrderBy 族分居两模块，S3-d 首踩本批再踩）。**验收**：check -p pks-matview ✓ / 根包 check --lib 双面 ✓ / check --tests 958 目标 0 错 ✓ / lib 过滤 53/54（1 红 = serde_json 整数/浮点等值陷阱 pre-existing：断言 `data["sum"]==0` 但 `Value::from(f64 0.0)` 序列化为 0.0，HEAD 原版同款行为+测试 07-13 写，非迁移引入）/ 集成 37/37 + 7/7 ✓。

**#4 补刀落账（2026-08-24 晚，dep_map 复跑揪出的残环，2 commit）**：S1 破环#4 落 pks-plugin-core 时把 index.rs（IndexPlugin trait）留根包，理由"依赖 TypedColumn 列存内核类型"——dep_map 复跑发现该理由是**类型阻塞环**：storage/table/handle.rs:7 直引 `crate::plugin::IndexPlugin`（storage→plugin 反向至今活着）。两步闭合：①**TypedColumn 族下沉 pks_common::columnar_types**（`2ad30873`）：I4Buffer/TypedColumn/ColumnType/Encoding/Aggregation/TargetType/compare_values/values_equal 整段 ~1080 行，依赖画像纯（serde/std/tracing warn!），与 CompactValue/Row 同层纯数据——S1 就该同批下沉的漏网；trait 反转不可行实证（TypedColumn 深嵌 IndexPlugin 签名：IndexQuery 字段 + build/search 参数，反转=污染整个接口）。原位 types.rs 转纯 shim，全库零改动。②**IndexPlugin trait 入 pks-plugin-core**（`31d29ff3`）：TypedColumn 解耦后 trait 零根包业务依赖，git rename 迁入 + 原位 shim；index_impl（rtree 实现，依赖 storage::rtree）按既定裁定留根包（实现域随 S3-c）。**验收**：两步各自 check -p 双 crate 绿 + 根包 lib 0 错 + check --tests 958 目标 0 错；columnar_store 过滤 177/177；plugin 过滤 123/137（14 红 = embedding_impl 已迁 pks-graph（96bf3a5d）+ 消息 i18n 化（c169d63c）vs 根包测试 07-16 写等中文——pre-existing 债，语义归 embedding_impl 所有者）。**storage→plugin trait 面反向闭合**（handle.rs 经 shim 引 plugin-core 的 trait，crate 化后 storage 只依赖 pks-plugin-core）。

**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _tests 后缀的测试文件），生产面真身仅 17 处/9 文件、5 个符号；protocol→storage 真身 4 处全部来自 audit 域（第 5 处 PaxBackend 在 cfg(test)）。两批闭合：**批次A**（`a4157778`）——FilterOp/parse_filter（filter.rs 686 行）+ parse_update_operation（update_operations.rs 123 行）git mv 下沉 `pks_common::protocol_types`，原位 re-export shim（与 3e9abb58 协议类型族下沉同构，FilterOp 是 storage 过滤求值核心契约）；UpdateOperation 已在 protocol_types::types 故 super::types 引用语义不变；8 个干净 storage 生产文件 import 改 pks_common 直引（bitcask×3/pks_backend×2/pax_scan_filter 11 处/observer.rs——ChangeEvent 改 pks_common::change_event）；pks-common 补 regex（$regex parse 期 dry-run）。**批次B**（`a08dfac0`）——audit_log/audit_table/audit_log_helpers（1744 行）真身是横切持久化服务（StorageBackend 写 __audit_log 系统表 + channel 后台 writer + SM3 链 WORM 归档）非线协议，protocol→storage 全部生产依赖来自该域，整域 git mv 挪 `src/executor/audit/`（两测试文件随迁改名去 protocol_ 前缀，符合 *_tests.rs 复数规范），protocol/mod.rs 留 re-export shim（engine/executor/hooks 消费者零改动）；system_tables 留 protocol（纯常量清单，validate.rs 消费）。**终态**：protocol→storage 生产依赖 **0**；storage→protocol 仅剩 2 处 = validate_table_name*（backend_impl.rs:96/127，全在同事 i18n 热区，其落账后改 pks_common::error 直引即收口）；protocol 域余下 = 纯线协议（validate/system_tables/请求响应族/rate_limiter/idempotency_cache），**S3-b pks-protocol crate 实体画像已清洁**。**验收**：check -p pks-common 绿（211/211）/ 根包 check --lib + check --tests 0 错 / executor::audit 34/35 绿（唯一挂起 test_head_hash_recovery 经基线二进制复跑同款挂起实证 pre-existing——purge/restart 链路锁等待）。**测试甄别方法论沉淀（worktree 基线比对法）**：filter/parse_update 过滤集工作区 33 红疑云，建 detached worktree（干净 HEAD c18433b9）共享 target 复跑同过滤集——基线 78 红 ⊇ 工作区 32 红、**新增失败 = 0**、同事未提交断言修复另治好 46 个基线红；单红归因用基线二进制直跑（pks_db-0c7337442960c0ce.exe）。filter_optimizer 3 红 = BugHunt-R3 宽松数值比较（035344d6 生产有意改）vs 陈旧断言，留档不代修。**经验**：i18n 大扫描期间任何测试红都先疑消息断言，worktree 基线比对是把"猜"变"证"的标准手段（冷编译 ~7 分钟换一个确定性结论，值）。

**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2-2 批 7/8（29 文件：error.rs 29 模板英文化 + datafusion 117 串 + zh_CN.tsv +139 + 断言同步 11 测试 + plan25 落账）②`fd2b93ab` plan33 pax 四件套（recluster 两遍内存受界重建 + I64/U64 混流修复 + 同 key 覆盖写 + recluster 事务拒绝 409）③`11ec62c2` 安全双件（VectorCompact/DedupVector 入危险操作名单 + 迁移域两系统表白名单）④`581b7eee` context.rs register_foreign_all DashMap 死锁修复（持读锁迭代中同 key insert 互等——RwLock 不可重入）+ plan33 文档。代提交前已实测该工作区状态 check --lib/--tests 0 错（#12 批验证即带着他们的改动跑的）。**热区就此全开**。

**#1/#6/#5/#9 四环连破（2026-08-24 深夜，热区开窗后连续 4 commit）——13 环全部已破**：

- **#1 error↔storage**：S1 迁 error.rs 入 pks-common 时已顺手破（独立 crate 结构性零反向 + BitcaskEngine 改 Box<dyn Error> 变体 + From impl 落 storage 侧 engine/error.rs），本日仅收口记账。
- **#6**（`23f9d2dc`）：记账 5+4 处实查双向各 2~4——ObjectStoreConfig 下沉 pks_common::storage_config（与 BitcaskConfig 同居）；BitcaskParams 别名改直引（S1 下沉的漏网尾巴，pks_common 里别名早已备好）；EmbedGlobalConfig 改 pks_graph 直引（真身 S3-a2 已迁，pks-graph 非 optional 无需门控）；io_util×2 改 pks_common 直引。双向归零。config 域 2 红（save 期望"不存在目录报错" vs 🟠-6 create_dir_all 幂等建目录（078529ba）+ load 期望 Err vs 缺省回退）经基线二进制复跑同款双红实证 pre-existing。
- **#5**（`24426a43`）：预案"TxnSessionRegistry 挪 engine 侧"实查不可行——它深依赖 PksSessionContext（datafusion 域），挪走只是换符号续环。改 **Any 槽位擦除**：PksDb 持 `OnceLock<Arc<dyn Any + Send + Sync>>`（L4 ↛ L5 标准缝，与 distributed 字段 feature 门控同构），datafusion 域 registry_for(db) get_or_init 惰性构建 + downcast 取回；首次访问前等价空注册表，行为与旧版一致。engine→datafusion 归零。顺手补 handle_sql_post 导出（集成测试自诞生（c169d63c）即 E0432 编译不过）。集成 5/7（2 红 = DF 引擎 Statement(TransactionEnd) NotImplemented，通道首次打通即见，语义归 DF 升级批）。
- **#9**（`44a5de4e`）：预案"router trait 反转"实查无必要——反向 5 处全部集中在 handler.rs 一个文件，它本质是 /api/sql HTTP 入口胶水（唯一生产消费者 mcp/http_sql.rs），git mv 挪 `src/mcp/sql_http_handler.rs`（双面设计保留：sql-compat-only 走 SqlCompatPlugin 退路）即断，零 trait 设计成本。sql_compat 就此纯化为 parser/translator/functions 翻译层；datafusion→sql_compat 9 处纯函数引用保留（L5 同层单向合法）。
- **终验**（dep_map_rerun_s3.md 更新）：13 环生产边全部归零或单向合法。幻影 trait 名规律第四/五例（#5 挪侧不可行、#9 trait 反转无必要）——**dep_map 预案的价值在画像定位，解法必须实查环体真身后现场裁定**。下一跑道：S3-b pks-protocol（画像已清洁）→ S3-c pks-storage → executor/distributed 本体 crate 化（194+82 引用面）。
**S3-b pks-protocol crate 本体落地（2026-08-24，L2 存储协议域第二员，workspace 第 15 员）**：实查发现 protocol 域比画像预期干净一个数量级——类型层早已全在 `pks_common::protocol_types`（12 个 shim 文件），真身仅 4 实文件 ~1.4K 行（validate 478/idempotency_cache 404/rate_limiter 400/system_tables 129）。git mv 4 实文件 + 3 测试（validate_coverage 随迁改名去 protocol_ 前缀）入 `crates/pks-protocol`；路径改写三件套：`crate::protocol`→`crate`、`crate::error`→`pks_common::error`（40 处）、validate 3 个 pub(crate) 升 pub（跨 crate 消费者 engine/mod.rs:475 + mcp 测试）；lib.rs 转发 pks_common::protocol_types 的 operation/request/response/response_error_code/types 模块（随迁代码 `super::operation` 零改动）。root src/protocol/mod.rs 转纯转发层（4 行 mod 声明改 pub use pks_protocol::x，audit shim 保留）。**测试分流裁定**：35 纯 protocol 测试留 root 走转发层（零改动）、2 跨域（fuzz_corpus_supplement/round40 引 storage）留 root、3 直测实文件的随迁；cov_r6_protocol.rs（272 行 #[test] 文件）mod.rs 无挂载 = 死文件，维持原状留档。**storage→protocol 2 处收口**：backend_impl.rs:96/127 validate_table_name* 改 pks_protocol 直引（#12 落账预留的收口动作）。**5 个陈旧断言随迁修复**（worktree 基线实证 pre-existing 后顺手治）：4 个 backup_path 测试断言修复前行为（.pksb 强制+隐藏文件拒绝是后加安全修复，测试路径补 .pksb 后缀保本意）；validate_node_count_exact_limit 按全 filters map 总量断言 vs 生产码每 filter 值独立计数——重写为单键数组真边界测试（99_999 过/100_000 拒）。**验收**：check -p pks-protocol 绿 / 根包 check --lib 0 错 / check --tests 959 目标 0 错（40 秒）/ pks-protocol 68/68 全绿 / 根包 protocol:: 域 36 测试运行时验证留夜间窗口（白天全量测试二进制链接压死机器一次，改轻量口径）。**依赖终态**：protocol 域全部类型+运行件出根包；storage→protocol 经 pks_protocol 跨 crate 单向边；审计转发 shim（executor::audit）是 root mod.rs 唯一域内依赖。


**S3-c 画像 + 批1 binary_codec 下沉（2026-08-24，画像 83fbae5a / 批1 本 commit）**：画像三大裁定——①storage 生产面对未 crate 化域零真实依赖（12 处可疑全定性：6 死文件+4 破环有意 shim+1 root 转发+1 文档注释）；②真身 = pks-storage 本体 ≈33K + pks-bitcask 家族 26.5K（蓝图 S2 欠账变前置批）；③顶层 24 个无挂载死文件（mod.rs:19 注释称 simple_actuate_debug 已删除实存）= 测试归位规范条 4 清理主体。子树依赖矩阵驱动六批方案（详见 docs/reports/s3c_storage_profile.md）。**批1 执行**：binary_codec 5 文件 742L 整目录 git mv 下沉 `pks_common::binary_codec`（蓝图 L0 codec 归宿；bitcask L1 依赖它的层级反向唯一解）。实查修正画像：pks_codec 操作层适配层先前批 C 已下沉，本批迁的是列存二进制编解码面（有序编码/SIMD 批量解码/CompactValue codec/FORMAT_V2/V3）。路径改写仅 5 处——decoding/encoding 的 CompactValue/SmallStr 改 `crate::value`（已在 common）、format_decimal_i128 改 `crate::decimal`（pks_backend/decimal.rs 实为 4 行 shim 真身在 common）、mod.rs pks_codec 转发改 crate 内直引。原位 glob shim 保 `crate::storage::binary_codec::X`（含 pks_codec 子路径）全库零改动。**core.rs 定性**：43 行 StorageCore trait 生产零消费者（仅 3 测试文件引用），留 root 随批6 死文件清理一并处置。**验收**：check -p pks-common 绿 / 根包 check --lib 0 错 / check --tests 959 目标 0 错（轻量口径，白天不链接全量测试二进制）。

**S3-c 批2 pks-bitcask 落地（2026-08-24，两笔 0458df7e + 本 commit，workspace 第 16 员）**：画像三大随行裁定先行——①learned_index_pla 已是 shim（region/types/sorted_index.rs 改引 pks_learned_index，feature 转发 learned-index = dep:pks-learned-index）；②value_compress(124L)+storage_strategy(409L) 纯叶子随迁（前者仅引 strategy.global_config，后者仅 std/OnceLock）；③gc_worker 双构造面（start_with_callbacks 零依赖被 open.rs 消费 / start() 引 region::RegionManager）随 bitcask 整体走。**批2A**（0458df7e）：pks_backend 契约纯件 serialize/timestamp/transaction/utils 七文件 ~330L 下沉 pks_common::backend_utils（bitcask 与 pax 共同契约面；crate 内改写 pks_common 去前缀/super::types→crate::value/binary_codec 路径；补 once_cell REGEX_CACHE）。教训：root 转发层首版漏删 types::{CompactValue,Row,SmallStr} re-export 致 97 错——转发必须逐行对照原 re-export 清单。**批2B**（本 commit）：bitcask(20.1K)+bitcask_backend(5.4K)+camal_tuner+region+gc_worker+secure_record+storage_strategy+value_compress+crdt/crdt_merge+bloom+core(StorageCore)+crypto_guard(gm 门控随迁) 整体 git mv 入 crates/pks-bitcask，119 文件 4 轮字节级改写 ~360 处（crate::storage::x→crate::x + pks_common 真身模块拆分 value/storage_backend/backend_utils/binary_codec + pks_crypto::crypto:: 前缀）。**六个实查修正留档**：①secure_record 的 CryptoGuard 依赖实为 crypto_guard 目录（gm 门控，随迁并双侧补回 #[cfg(feature="crypto-gm")]——门控丢失是迁移首夜最大坑）；②batch_sm2_scalar_mul 真身在 pks-crypto 非 pks-gpu（root gpu 门面是转发层，guard_helpers 直指真身）；③pks_crypto 模块多一层 crypto::（rng/sm2/sm3/sm9/big_int/ec 全在 crypto:: 下且多 gm 门控——default 面 check 报错要先疑门控误报）；④孤儿 impl From<RegionMeta> for SealedRegionMeta 随 RegionMeta 挪入 crate（E0117）；⑤profile.rs 的注册表 extern 需 #[link(name="advapi32")]（root 时代由别处捎带链接，独立 crate 后必须显式）；⑥pub(crate) 升 pub 面 15 符号（serialize_row 族/begin_impl 族/TxnJournal+TxnRecord/regions 字段/pending_undo——root 侧 crash_recovery_tests 等跨 crate 消费者决定）。feature 面：learned-index/crypto-gm 双转发（根包同名 feature 已挂 pks-bitcask/xx）。**验收**：check -p pks-bitcask 三面 0 错（default/crypto-gm/crypto-gm+learned-index）/ 根包 check --lib + no-default+distributed + check --tests 0 错 / pks-bitcask 测试 151/151 绿（crypto-gm 面；default 面 141+3 红 = hot_toggle 三测需 gm provider，feature 面变化非语义回归）。root storage/mod.rs 转 8 组 pub use 转发，全库 crate::storage::bitcask::X 等路径零改动。

**S3-c 批3 pks-storage 骨架+叶子层落地（2026-08-24，本 commit，workspace 第 17 员）**：crate 立于 crates/pks-storage（Cargo：pks-common/pks-bitcask/pks-plugin-core + serde/serde_json/rayon/tempfile/tracing；feature approx-query→optional pks-approx 转发，根包同名 feature 已挂）。**批3 迁入面**：15 散装叶（adaptive_cache/aeris_filter/column_chunk_secure/compact/observe/observer/pax_double_buffer/pax_parallel/persistence/sandbox+sandbox_helpers/text_dedup/ttl/zone_map/zset_view）+ table 基座（handle/stats，64L）+ columnar_store 基座（block/manager/table/types/zero_copy/zone_map ~2K）。**五处实查修正留档**：①sandbox 是"单文件+同名子目录并存"布局——sandbox_helpers.rs 必须落 crate::sandbox/ 子目录（flat 摆放 E0583）；②observer 的 lock_util→pks_common::lock_util（S1 已下沉，直引真身）；③handle.rs 的 entity/IndexPlugin 双依赖实查真身都在已立 crate（pks_common::entity::EntityDef + pks_plugin_core::index::IndexPlugin——root src/plugin/index.rs 是 6 行 shim，环 #4 早已破，storage 侧直引即可，L2→L0 合法）；④ObserverSystem 实现 pks-approx TableChangeNotifier 的孤儿 impl 随类型挪入 pks-storage（trait 在 pks-approx、类型随批3 迁走，root 侧 E0117）——首个 feature 门控跨 crate impl 案例；⑤pks_common 顶层 re-export 面不含 CompactValue/Row/StorageBackend，须走 value::/storage_backend:: 真身路径（与 bitcask 批教训一致）。**验收**：check -p pks-storage 0 错 / 根包 check --lib 0 错 / check --tests 0 错 / 三档 feature（approx-query/crypto-gm/no-default+distributed）0 错。root mod.rs 16 组 pub use 转发（compact/persistence 原本无挂载，本批顺手补转发归位）。

**S3-c 批4 pks-storage 中层落地（2026-08-24，本 commit）**：七目录 40 文件 ~5.8K 迁入——wal(7文件 1.27K，GroupCommitWal 真身)/saga(4文件 336L)/pipeline_core(5文件 711L)/pax_compress(6文件 1.46K，zstd)/pax_incremental(6文件 941L)/field_index(4文件 346L)/alt_index(8文件 742L)。路径改写四类：crate::storage::→crate::、crate::error→pks_common::error、crate::core::StorageCore→pks_bitcask::core（StorageCore 真身随批2B 在 bitcask）、io_util→pks_common。Cargo 补 parking_lot/zstd/crc32fast/crossbeam-channel 四三方。**本批最重要发现——crypto-gm feature 转发链断裂（批3 就埋下，批4 暴露）**：pipeline_core/crypto.rs 的 Sm4CbcEncryptor::new 与 Sm4Cipher 引用全在 #[cfg(feature="crypto-gm")] 门内，而根包 crypto-gm 只转发到 pks-crypto/pks-auth/pks-bitcask 三员，pks-storage 未挂——root --tests（gm 面）编译时 crate 侧门控面全灭 10+ 错。修法：pks-storage 加 crypto-gm feature = ["dep:pks-crypto", "pks-crypto/crypto-gm"]（optional pks-crypto 依赖），根包 crypto-gm 数组补 "pks-storage/crypto-gm"。**教训入册**：每立一个含 cfg(feature) 门控代码的新 crate，同批必须把根包同名 feature 的转发补上（feature 面差异用 root --tests 验证，单 crate check 看不见 gm 面内路径错误——fill_random 行内路径错就是只在 gm 面暴露的）。另：AltIndex.data 字段与 AltIndexData.dirty 升 pub（root 测试消费，publish=false 受控口径）。**验收**：check -p pks-storage（default+gm 双面）/ 根包 check --lib / check --tests 961 目标 / 四档 feature（approx-query/crypto-gm/learned-index/no-default+distributed）全 0 错。

**S3-c 批5 pax_backend 顶层组装落地（2026-08-24，本 commit，S3-c 收官）**：三目录 47 文件 ~16.2K 迁入——pax_backend(27文件 13.1K，PAX 列存引擎本体)/tiered_store(13文件 2.0K，L0/L1/L2 分层)/filter_optimizer(7文件 1.1K)。路径改写六类：crate::storage::→crate::、bitcask 域→pks_bitcask::、entity/error/io_util/binary_codec→pks_common::、gpu→pks_gpu::gpu、pks_backend 契约层按真身拆分（storage_backend/value/backend_utils/decimal 四家，多符号 use 语句整行重写分组）、pks_protocol 直引。Cargo 补 dashmap/lz4_flex/memmap2/smallvec/bytes/rustc-hash/postcard + 跨 crate 依赖 pks-gpu/pks-protocol + optional object_store/tokio/futures。**本批五个实查修正留档**：①dashmap 双版本陷阱——crate 侧写 "6" 与根包 "7.0.0-rc2" 各解析一份，DashMap<String,EntityDef> 跨 crate 类型不匹配（trait inject_entity_graph 签名 E0053/E0308）——**新 crate 依赖版本必须对齐根包 Cargo.toml 逐字**；②object_store 包名下划线（object-store feature 名 vs object_store crate 名）；③object-store 面依赖组：object_store 0.11(对齐根包)+aws/gcp/azure 云面 feature+optional tokio(rt,rt-multi-thread)+futures——block_on 拉冷层的 async 面缺一就 E0277/E0433 连锁；④环 #11 收尾实证：tiered_store::backends 的 rpc re-export 在 crate 内断链（真身 distributed::tiered_rpc，storage 不能反向依赖）——tests/cold_tier_rpc.rs 三处改直引 distributed::tiered_rpc（跨域集成测试留 facade 的规范本就允许直引）；⑤root mod.rs 的 Edit 误伤修复（桥方案回退时切坏大括号——python 切片改 mod.rs 后必须 check 验证再进行下一步）。**验收**：check -p pks-storage（default+object-store 双面）/ 根包 check --lib（default+object-store+crypto-gm+learned-index+distributed,object-store+no-default+distributed 五面）/ check --tests 961 目标全 0 错。**S3-c 至此收官**：pks-storage 终态 = 15 散装叶+table+columnar_store(批3)+七中层目录(批4)+pax_backend+tiered_store+filter_optimizer(批5)，root src/storage 仅剩转发 mod.rs + 测试 + 归位残留（bm25 hybrid 随 pks-vector、agent_memory 随 pks-ai，S3 尾批）。

**S3 尾批 pks-ai + bm25 hybrid 归位落地（2026-08-24，本 commit，workspace 第 18 员，S3 全段收官）**：①pks-ai 立 crate——agent_memory 存储层真身（115L，纯 serde 数据件：MemoryEntry/MemoryType/RememberResult，零 crate 内依赖）自 root src/storage 迁入，root 原位薄 shim；ai-native feature 由空转 `["dep:pks-ai"]`（optional dep）。executor 方法面（src/executor/agent_memory.rs+helpers，432L，DsqpExecutor 操作实现）留 root，S4 pks-executor crate 化时归位——agent_memory 同名双处的裁定兑现：存储层 → pks-ai，方法面 → pks-executor。②bm25 hybrid（HybridSearcher 137L + tests 290L）随 VectorStore 归位 pks-vector（pks-vector 补 pks-fulltext 依赖，vector→fulltext 方向合法）；root bm25 门面转 `pub use pks_vector::HybridSearcher`。**三个实查修正**：①fulltext bm25 符号走顶层 re-export（mod rrf/index 是私有子模块，E0603）；②pks-vector 的 `mod storage` 私有——对外暴露必须 lib.rs 符号直转（`pub use storage::bm25` 不够，storage 本身不可见）；③python 改 lib.rs 结尾无换行时 replace 静默失败——锚串 replace 后必须 assert 验证。**验收**：根包 check --lib/--tests + 四 feature 面（vector-search/crypto-gm/ai-native/no-default）全 0 错。**S3 全段至此收官**（S3-a feature crate 七员 + S3-b protocol + S3-c storage + 尾批 pks-ai），workspace 18 员。

## S4-批A 落账（2026-08-24）：S4 前置小手术——四处契约归位

**裁定依据（画像实测）**：distributed→executor 生产反向引用 = **0**（87 处自引/57 storage/18 error/2 entity/2 crypto/1 protocol/1 auth，全部已 crate 化）——**S4 顺序修正为 distributed 先（批B）、executor 后（批C）**，破环 #8 无虞。executor 侧 plugin 引用 4 处中仅 spatial_ops/ops.rs 用实现域符号 RTreeIndexPlugin。

| 手术 | 去向 | 理由 |
|:---|:---|:---|
| AuditConfig（47L 纯数据，serde+deprecated 字段） | **pks-common**/audit_config.rs | executor/audit 契约依赖类型（from_config/retention_from_config 签名），pks-executor crate 化前置；root config 原位 re-export 零改动 |
| StorageEnginePlugin trait + PluginExt finder | **pks-plugin-core**（storage_engine.rs/ext.rs） | StorageBackend 已契约化入 pks-common（S3），trait 彻底零实现域依赖；具体插件（Bitcask/Pax）留 root 实现域（依赖 pks-bitcask/pks-storage 后端） |
| RTreeIndexPlugin（274L 含 5 测试） | **pks-spatial**/rtree_plugin.rs | 插件与 rtree 算法本体同域（S3-a3 本体已迁）；root index_impl/rtree.rs 薄 shim；pks-spatial 补 pks-common/pks-plugin-core 依赖 |
| learner.rs（49L，消费面全在 engine 域） | root 内 **executor→engine** | 唯一生产消费 engine/config.rs（注释级）+ 2 测试文件经路径引用；executor 域去 config 依赖（PksConfig 签名）随之解除 |

**实查修正两笔**：①postcard 在 pks-spatial 是**生产**依赖（persist.rs wire format），S3-a3 误置 dev-deps，本批随 rtree_plugin 入 lib 暴露并修正；②plugin/mod.rs 的 PluginExt 空实现（DsqpProtocolPlugin/SmCryptoPlugin）随 trait 下沉入 ext.rs，具体引擎插件 impl 留 root（impl 跟随具体类型）。

**验证门**：`cargo check -p pks-plugin-core -p pks-spatial -p pks-common` 绿；root `cargo check --lib` 绿（5 warning 皆既有）；root `cargo check --lib --tests` 绿（0 error，白天轻量口径）；check-test-ratio.sh 过。E0603 私有 trait 一笔（storage.rs use→pub use）当场修复。


## S4-批B 落账（2026-08-24）：pks-distributed 立 crate（S4 最大单域收官）

**迁移**：src/distributed 35 文件（22.0K 行）整体 git mv → crates/pks-distributed/src；root 原位薄转发（src/distributed/mod.rs，cfg 面与 root 对齐：crypto-gm→node_auth、distributed→proto/grpc_transport/grpc_node_client/w3c_trace）。workspace 第 19 员。

**零改动技巧（别名区）**：域内 35 文件的 `crate::storage::X` 等 root 时代路径原样保留——lib.rs 顶部建同名 pub mod 别名区（storage→pks_storage/pks_common/pks_bitcask、error/entity/lock_util→pks_common、auth→pks_auth、protocol→pks_protocol+change_event、hooks→pks_hooks、crypto→pks_crypto、distributed→自指全列）。域内文件仅 2 处实质改动。

**破环与门控实查修正**：
1. **cache 反向依赖**（runtime.rs 3 处 `crate::cache::CacheManager` 真身 executor 域）→ `CacheInvalidator` trait 弱依赖注入（pub trait + `Arc<dyn>` 三处 + root src/executor/cache/mod.rs 挂 impl）；调用点 invalidate_table(&str) 签名对齐。
2. **start_raft_server 补 cfg 门**：root 时代该方法常编但引用 cfg(distributed) 模块，靠 default 含 distributed 掩护从未在无 grpc 面编译——S4-批B 补 `#[cfg(feature = "distributed")]`（同修 mod tests 内 multi_shard 测试）。
3. **feature 双档**：crate 内 `distributed = ["grpc"]` 别名（保域内 cfg 文本零改动）+ `grpc`（真依赖档：prost/tokio/hyper/hyper-util/http-body-util/reqwest）+ `crypto-gm`（pks-crypto/pks-auth 转发 + base64 optional）。root 转发：distributed→"pks-distributed/distributed"、crypto-gm 数组补 "pks-distributed/crypto-gm"。
4. **依赖面实查**：postcard/tiered_rpc 生产依赖非 dev；hex/base64/prost 补齐（版本逐字对齐根包）；pks-auth/pks-crypto 非 optional（remote_backend 常编引 owner_stamp/principal）。
5. **pub(crate)→pub**：load_shard_map_snapshot（root engine/builder 装配面调用，publish=false 受控口径）。

**验证门**：`-p pks-distributed --features distributed` 绿；`-p pks-distributed` default 面绿；root `--lib`/`--lib --tests`/`--no-default-features`/`--no-default-features --features distributed` 四档全绿；check-test-ratio.sh 过。

**遗留（S4-批C/夜间窗口处理）**：integration_tests.rs（860L，15 测试）已随迁 crate 内（#[cfg(test)] 挂载原样）；跨 crate 集成测试面 root tests/ 8 文件引 `pks_db::distributed::` 经转发层零改动。

## S4-批C 落账（2026-08-24）：pks-executor 立 crate（S4 全段收官）

**迁移**：src/executor 127 文件（22.7K 行）整体 git mv → crates/pks-executor/src；secondary_index（root storage 侧 420L 实码，生产消费方仅 executor 的 state.rs/select_gsi.rs）随域同迁，root storage/mod.rs 转发。root 原位薄转发（src/executor/mod.rs 重写 + lib.rs cache 转发）。workspace 第 20 员。

**零改动技巧（别名区）**：lib.rs 别名区含 storage（41 子域：pks_storage/pks_bitcask 直转 + pks_common 转发 binary_codec/io_util/pipeline/pks_backend + feature 门控面 diskann/hnsw_persist/graph_rag/rtree/tokenizer/vector 等 + secondary_index/gpu 自域）+ error/entity/lock_util→pks_common + protocol（含 audit_log 回转本 crate audit）+ auth/hooks/monitoring/net_guard/crypto→pks_obs + config（audit_config）+ plugin（pks_plugin_core index + pks_graph embedding_impl）+ distributed（含 CacheInvalidator）+ executor 自指（显式符号列 + DISTRIBUTED_HLC cfg 门转发）。

**门控与结构实查修正（16+ 轮收敛）**：
1. **gpu 门定性修正**：root 时代 storage/gpu 是无 cfg 门薄门面（`pub use pks_gpu::gpu::*`，pks-gpu 为 root 非 optional 依赖，ash 由 pks-gpu 内部 gpu feature 门控自降级，gpu 在 default）→ pks-executor 同构：pks-gpu 非 optional + 别名区无门 + `gpu = []` 空 feature（root "pks-executor/gpu" 转发保持）。
2. **approx-query 档拉 pks-storage/approx-query**：ObserverSystem: TableChangeNotifier impl 在 pks-storage 且门在 approx-query feature。
3. **差一档修正**：pks_matview::materialized_view::*（vector/learned_index 同类）。
4. **pks-common protocol_types 补顶层 re-export**：AggregateField/AggregateFunction/AggregateSpec/OrderBy/Pagination/SortDirection/UpdateOperation。
5. **幽灵 cfg 残留**：失败脚本拼接残留 `#[cfg(feature = "executor")]` 把别名块整段门掉——逐字节定位 `}#[cfg` 拼接处删除。
6. **E0364/E0365 可见性**：aggregate/actuate/actuate_helpers 等 14 模块升 pub；DISTRIBUTED_HLC pub(crate)→pub。
7. **root 装配面 pub(crate)→pub（publish=false 受控口径）**：DsqpExecutor 8 字段（metrics/observers/crypto_guard×2cfg/hook_registry/ttl_manager/audit_manager/query_tracker）+ 5 方法（vector_stores/embed_manager/embed_config/transql_engine/clear_plan_cache）+ 测试面 2 项（text_indexes/entity_graph 字段）——mcp/admin 与 engine/config 直字段访问面。
8. **补依赖**：regex/tokio(rt,sync)/smallvec/crossbeam-channel + sha2/rayon/unicode-normalization；PKS_DB_VERSION 以 `env!("CARGO_PKG_VERSION")` 等价重建。

**feature 面（与 root 同名 1:1）**：vector-search/graph/spatial/fulltext/approx-query/mat-view/learned-index/gpu(空)/ai-native/distributed/crypto-gm；root Cargo.toml 9+1 feature 各补 "pks-executor/X" 转发。deps：pks-common/bitcask/storage/protocol/auth/hooks/plugin-core/obs/crypto（常编）+ optional pks-distributed/vector/graph/spatial/fulltext/approx/matview/learned-index/gpu/ai。

**验证门**：`-p pks-executor --features "全 11 feature"` 绿；`-p pks-executor` default 面绿；root `--lib`/`--lib --tests`/`--no-default-features`/`--no-default-features --features spatial`(与 approx-query)/`--workspace` 六档全绿；check-test-ratio.sh 过（仅既有 date_functions 建议性告警）。

**遗留（夜间窗口）**：executor 域测试运行时验证（--tests 面仅类型检查）；dedup/error_handling_boundary 两文件救回；state.rs 38 warning（unused import 居多，非阻断）。

## S5-批A0 落账（2026-08-24）：pks-config 立 crate（engine 前置裁定）

**顺序修正**：原计划 S5 首批 pks-engine，但 engine 引 `crate::config` 19 处（PksConfig/ClusterMode/StorageConfig/AuditConfig 满屏）而 config 真身仍在 root——config 不独立则 engine 的 crate::config 别名无真身可指。config 画像极窄（16 文件 5.0K 行；跨域仅 error 6/distributed types 2/auth RlsMode 2/storage 1，全部已 crate 化）→ **pks-config 先行**。workspace 第 21 员。

**迁移**：src/config 16 文件 git mv（R100×15 + lib.rs 改造）；root src/config/mod.rs 重写薄转发（符号面按全库消费实测：PksConfig/Cluster 族/engine·mcp 面子配置/ConfigHierarchy·ConfigOverride 族 tests 面/env_override 模块）。

**别名区**：error→pks_common、auth→pks_auth（RlsMode）、distributed→pks_distributed（cfg 门）、storage→pks_storage（仅测试）、config 自指块（域内测试 root 时代 crate::config::X 路径）。

**feature 双档**：crate 内 `distributed = ["dep:pks-distributed"]`（cluster.rs to_cluster_config 门 + 别名区同步 cfg）；root `distributed` 数组补 "pks-config/distributed"。**pks-config 本体非 optional**（root 时代 config 常编无门同构）。

**实查修正**：①tracing 漏依赖；②cluster/hierarchy/r#override/override_types/subconfigs/env_override 六模块升 pub（root 转发面需要）；③pks-distributed 在 crate 内 optional（root 时代 cluster.rs to_cluster_config 有 cfg(distributed) 门，同构）。

**验证门**：`-p pks-config` default 面 + `--features distributed` 双绿；root `--lib`/`--lib --tests`/`--no-default-features` 三档绿；check-test-ratio.sh 过。

**下一步 S5-批A**：pks-engine（15 文件 6.9K + hooks 具体插件 2.4K）——crate::config 别名将转指 pks-config。

## S5-批A 落账（2026-08-24）：pks-engine 立 crate（装配层核心，workspace 第 22 员）

**迁移**：src/engine 15 文件（6.9K）+ src/hooks 3 文件（adapters/write_logger 具体插件，2.1K）+ src/plugin 生产件 4 文件（mod/storage/index/index_impl，PluginRegistryExt 装配面）+ plugin 8 测试文件归 tests/。root 三处薄转发（engine/hooks/plugin mod.rs 重写）。config.rs→engine_config.rs 改名（避让 config 别名块——root 时代 crate::engine::config 自指路径在 lib.rs re-export）。

**别名区（本批最复杂）**：13 域合成——error/entity/lock_util→pks_common；storage 14 子域合成门面（pks_backend 带 types/decimal 子模块→pks_common::value、auto_embed→pks_graph、materialized_view→pks_matview、region/camal_tuner/bitcask_backend→pks_bitcask、bm25→pks_fulltext、vector→pks_vector）；protocol 合成块（+event/audit_log/audit_table 回转 executor）；auth 合成块（+write_logger 族回转本 crate hooks，root leader_dml_hooks shim 同构）；executor 合成块（+cfg 门 init_distributed_hlc）；config 合成块；distributed 合成块（cfg 门 + node_auth crypto-gm 门）；crypto/monitoring/net_guard/plugin。

**feature 隐性依赖显式化（本批核心发现——root 时代暗门三处）**：
1. **ai-native→fulltext+vector-search**：agent_memory 的 Recall 引 execute_text_search（双门定义在 text_hybrid_ops），root 靠 default 三含掩护——engine 的 ai-native/vector-search 档补拉 executor 双档。
2. **fulltext 单开暗门**：dispatch.rs TextSearch 分支门 fulltext 但定义门 all(vector-search,fulltext)——root 时代 fulltext 单开必红、从未单查过。dispatch 门改 all 对齐。
3. **embedding_impl 无门**：executor 别名区误加 graph 门（真身 pks-graph 无门常编，auto_embed 的 ai-native 面依赖）——摘门；pks-graph 在 executor 内恢复非 optional。
4. **embed getter 暗门**：embed_manager/embed_config getter cfg(ai-native) 但 text_hybrid_ops 无门调用——match 块改 cfg 门结构 + 纯 BM25 回退显式化。
5. **mat-view→approx-query**：paper_ops 的 ObserverSystem: TableChangeNotifier impl 在 pks-storage 门后。

**root 侧**：distributed/crypto-gm/vector-search/graph/spatial/mat-view/ai-native 七档补 "pks-engine/X" 转发；PksDb 8 字段升 pub（mcp/cli 直访面，publish=false 受控）。

**验证门**：pks-engine default + 全 7 feature 面绿；root --lib/--lib --tests/--no-default-features + 8 单档抽查（vector-search/ai-native/graph/spatial/fulltext/mat-view/approx-query/learned-index）全绿；check-test-ratio.sh 过。

**遗留（夜间窗口）**：engine/hooks 域测试运行时验证；S5-批B 起 pks-sql-compat（3.4K）→ pks-datafusion（13.6K）→ pks-mcp（26.5K 热区）→ pks-pgwire（0.6K）。




## S5-批B 落账（2026-08-24）：pks-sql-compat 立 crate + pks-pgwire 暂存（workspace 第 23 员）

**迁移**：src/sql_compat 9 文件（3.4K）→ crates/pks-sql-compat（mod.rs→lib.rs）。root src/sql_compat/mod.rs 薄转发层重建（`pub use pks_sql_compat::*`，datafusion×3/mcp export.rs 消费点零改动——全在 datafusion-integration 门内，该档已含 sql-compat）。

**别名区**：engine/protocol→crate re-export；error/entity→pks_common；sql_compat 自指块（parser/translator/functions/spatial_functions/translator_filters 门 sql-compat；functions 实际双门 all(sql-compat, datafusion-integration)——真身模块声明原样迁来，自指块对齐）。

**依赖补齐（首检 2+1 错）**：①Cargo.toml 漏 pks-engine（别名区 `pub use pks_engine as engine` 需要）；②漏 csv（array_enum_uuid_functions.rs:50 csv::ReaderBuilder）；③pks-protocol 根补 types 7 符号重导出（OrderBy/Pagination/SortDirection/AggregateField/AggregateFunction/AggregateSpec/UpdateOperation——root src/protocol/mod.rs:44 转发面 crate 根原本只有 3 个 Dsqp 符号，translator.rs:7 消费暴露）。

**feature 暗门显式化（单 crate default 面 8 错暴露）**：root 时代整模块挂载点 `#[cfg(feature="sql-compat")]` 罩住一切，default 面从未编译过 lib.rs 根自身——crate 化后根永编。修正：lib.rs 根体（SqlCompatPlugin/extract_* 3 fn/sqlparser 导入）补 cfg(sql-compat)；自指块同门。default 面剩 date/decimal_functions 无门常编（真身声明无门，保持）。

**root 侧 feature 转发**：sql-compat 档 = [dep:sqlparser, dep:pks-sql-compat, pks-sql-compat/sql-compat]；datafusion-integration 档补 pks-sql-compat/datafusion-integration + **pks-engine/datafusion-integration**（PksDb::sql_txn_registry_slot cfg 门方法——root datafusion 域 txn_session_registry.rs:64 消费，engine 侧门从未被 root 档拉起过，暗门显式化）；pks-executor state.rs acquire_write_lock pub(crate)→pub（copy_engine/migration_tasks 消费，root datafusion 域 S5-批C 迁移前置）。

**pgwire 暂存裁定**：pgwire handlers 依赖 PksSessionContext（src/datafusion，S5-批C 才迁）——顺序改 sql-compat→datafusion→pgwire。src/pgwire 4 文件 git mv .plan34-staging/pks-pgwire/（保 rename 记录），root lib.rs pg-wire 挂载点改 compile_error! 熔断（注记回挂条件）。pg-wire 档本批不删（回挂时原样接回）。

**验证门**：pks-sql-compat default + 全 feature 双面绿；root --lib（含 sql-compat+datafusion-integration 档）/--lib --tests/--no-default-features + 单档抽查（sql-compat/datafusion-integration/pg-wire 熔断面）全绿；check-test-ratio.sh 过。

**下一步 S5-批C**：pks-datafusion（13.6K/17 文件）——完成后回挂 .plan34-staging/pks-pgwire 为 workspace 成员（handlers 引 PksSessionContext）。

## S5-批C 落账（2026-08-24）：pks-datafusion 立 crate + pks-pgwire 回挂（workspace 第 24/25 员）

**迁移**：src/datafusion 17 文件（13.6K）→ crates/pks-datafusion（mod.rs→lib.rs）；root src/datafusion/mod.rs 薄转发层重建。**pgwire 回挂**：.plan34-staging/pks-pgwire → crates/pks-pgwire（git mv 双跳保 rename 记录），staging 目录清空；root lib.rs 熔断 compile_error! 改薄转发 mod。

**别名区（datafusion）**：engine/sql_compat/protocol→crate re-export；auth→pks_auth；net_guard→pks_obs；error/entity→pks_common；storage 合成块（pks_backend→pks_common 门面 + columnar_store→pks_storage）；datafusion 自指块。**（pgwire）**：engine/auth/datafusion→crate re-export + pgwire 自指块；PKS_DB_VERSION 本地化改引 pks_executor。

**依赖补齐（首检暴露 6 轮）**：datafusion-table-providers/reqwest/dashmap/once_cell/crc32fast/pks-auth；feature 转发 pks-common/datafusion-integration（PksError::DataFusion 变体门）+ pks-engine/datafusion-integration（sql_txn_registry_slot 门方法）。

**feature 暗门显式化（3 处）**：
1. **foreign_provider 的 router 暗依赖**：Debug impl 引 sql-compat 门后的 mask_conn_str，root 靠 dfi 档含 sql-compat 掩护——crate 化 default 面暴露。修正：双门降级（sql-compat 档用真身；无档用 scheme://***@host 遮蔽，保"不泄漏明文密码"不变量）；mask_conn_str pub(crate)→pub。
2. **sql-compat 与 datafusion-integration 单开均断**：context.rs 消费 sql_compat::functions（双门模块）、域本体 87 处依赖 datafusion crate——两 crate 的 sql-compat 档均显式拉 datafusion-integration。
3. **root dfi 档未拉 pks-datafusion/sql-compat**：mcp import.rs/sql_http_handler.rs 消费 PksSqlRouter（router 重导出在 sql-compat 门后）——root dfi 档补 pks-datafusion/sql-compat 转发。

**pgwire 回挂修法**：datafusion-integration 档 = [dep:pks-datafusion, pks-datafusion/datafusion-integration, dep:datafusion, dep:async-trait, dep:futures]；pg-wire 档 = [dep:pgwire, dep:postgres-types, datafusion-integration, dep:sqlparser, pks-sql-compat/sql-compat]（handlers 引 parse_sql）。

**验证门**：pks-datafusion default+全面绿；pks-pgwire pg-wire+dfi 档绿（default 空 lib `#![cfg]`）；root --lib（default/no-default/tests/pg-wire/dfi/sql-full 五档）全绿；check-test-ratio.sh 过。

**下一步 S5-批D**：pks-mcp（26.5K/65 文件）——同事热区，动前协调窗口（git status 双查 + tasklist 查空两次）。

## S5-批D 落账（2026-08-25）：pks-mcp 立 crate（S5 收官，workspace 第 26 员）

**迁移**：src/mcp 65 文件（26.5K：生产 43 文件 15K + 测试 22 文件 11.5K 内联 cfg(test)）→ crates/pks-mcp（mod.rs→lib.rs）；root src/mcp/mod.rs 薄转发层。**build.rs 随迁**：dashboard 静态资源清单生成（dist 真身在仓库根，路径 ../../dashboard/dist 上跳两级；collect_dist_files 容错实现逐字对齐 root）。

**别名区（15 域）**：engine/executor/config/crypto(rng 经 pks_crypto::crypto 子模块)/hooks/sql_compat(datafusion-integration 门)/datafusion(dfi 门)/distributed(distributed 门)→crate re-export；protocol/monitoring 合成块（+audit_log 族回转 pks_executor / HealthStatusValue 经 pks_obs::monitoring）；error/entity→pks_common；storage 合成块 15 子域（pks_backend→common 门面、adaptive_cache/pax_backend/saga/tiered_store/wal→pks_storage、pipeline→common::pipeline_types、binary_codec→common、bm25/vector→fulltext/pks-vector(vector-search 门)、gpu→pks_gpu）；mcp 自指块。

**default 面对齐 root**：mcp 域 root 时代常编（lib.rs 挂载无门）——default = [http-server, distributed, crypto-gm, vector-search, fulltext]（root default 同款主面）。

**feature 转发链修正（暗门显式化 4 处）**：①distributed 档漏 pks-engine/distributed + pks-executor/distributed（PksDb.distributed/cluster_scaler 字段与 is_distributed 方法全在门后）；②crypto-gm 档漏 pks-executor/crypto-gm（crypto_guard 字段退化为 `Option<()>` 占位——&mut () 无 set_sign_enabled 的报错形态）；③vector-search 档漏 pks-executor/vector-search（transql_engine getter 门后方法）；④root 七档（http-server/mcp-sdk/sql-compat/dfi/crypto-gm/distributed/vector-search/fulltext/object-store）补 pks-mcp/X 转发。

**依赖补齐（8 轮）**：pks-executor/pks-gpu/hex/chrono/rust_xlsxwriter/parquet(optional)/futures(optional)/simd-json(0.14，http_sql 的 serde::from_slice)。

**验证门**：pks-mcp default + 全 feature 面（9 feature 全开）绿；root --lib/--lib --tests/--no-default-features + mcp-sdk+sql-compat+dfi 组合档全绿；check-test-ratio.sh 过；63 rename 全 100% + lib.rs 单文件 RM（别名区 125 行）。

**S5 全段完成**：config→engine→sql-compat→datafusion(+pgwire 回挂)→mcp 五批七 crate，L4/L5 层全部就位。剩 facade 定型（root 重导出+bin/cli/bench/ffi 收口）+ S6 收尾。

## facade 定型落账（2026-08-25）：root 重导出面冻结 + bin/cli/bench/ffi 收口

**验证矩阵（全绿）**：
- `cargo check --lib`（default + no-default）
- `cargo check --lib --tests`
- `cargo check --bins`（pks-db + benchmark）
- `cargo check --benches`
- `cargo check --examples`
- `check-test-ratio.sh` 过

**导出面审计**：grep 全库 `pks_db::X` 消费，tests 450 文件 + bin/cli/bench/ffi 全部 21 个顶级路径（auth/cache/cli/config/crypto/datafusion/distributed/engine/entity/error/execution/executor/hooks/mcp/metrics/monitoring/net_guard/pgwire/plugin/protocol/sql_compat/storage）在位；标量符号 PksDb/PksError/PksResult/DsqpOperation/DsqpRequest/DsqpResponse/PKS_DB_VERSION/memory_db 全部 pub use 导出。

**src 残余结构（S6 收口）**：shim 30 个（auth 14 / crypto 6 / protocol 51 含测试 / storage 430 含测试 / 顶层散装 10）+ 461 个 tests 文件。lib.rs 挂载点冻结——后续只做测试归位改名，不动生产路径。

**no-default 面已知缺口（归 S6）**：`tests/storage_tokenizer_tests.rs`（bm25/tokenizer 需 fulltext/vector-search）、`tests/executor_text_hybrid_ops_tests.rs`（execute_text_search 需 vector-search）、`src/storage/alt_index_*_tests.rs`（alt_index 需 feature）、`src/storage/agent_memory_tests.rs`（agent_memory 需 ai-native）——共 4 处，全是 feature 门后测试直引，S6 测试归位时一并修正。

## facade 定型落账（2026-08-25）：root 重导出面冻结 + bin/cli/bench/ffi 收口

**验证矩阵（全绿）**：
- `cargo check --lib`（default + no-default）
- `cargo check --lib --tests`
- `cargo check --bins`（pks-db + benchmark）
- `cargo check --benches`
- `cargo check --examples`
- `check-test-ratio.sh` 过

**导出面审计**：grep 全库 `pks_db::X` 消费，tests 450 文件 + bin/cli/bench/ffi 全部 21 个顶级路径（auth/cache/cli/config/crypto/datafusion/distributed/engine/entity/error/execution/executor/hooks/mcp/metrics/monitoring/net_guard/pgwire/plugin/protocol/sql_compat/storage）在位；标量符号 PksDb/PksError/PksResult/DsqpOperation/DsqpRequest/DsqpResponse/PKS_DB_VERSION/memory_db 全部 pub use 导出。

**src 残余结构（S6 收口）**：shim 30 个（auth 14 / crypto 6 / protocol 51 含测试 / storage 430 含测试 / 顶层散装 10）+ 461 个 tests 文件。lib.rs 挂载点冻结——后续只做测试归位改名，不动生产路径。

**no-default 面已知缺口（归 S6）**：`tests/storage_tokenizer_tests.rs`（bm25/tokenizer 需 fulltext/vector-search）、`tests/executor_text_hybrid_ops_tests.rs`（execute_text_search 需 vector-search）、`src/storage/alt_index_*_tests.rs`（alt_index 需 feature）、`src/storage/agent_memory_tests.rs`（agent_memory 需 ai-native）——共 4 处，全是 feature 门后测试直引，S6 测试归位时一并修正。

## S6 收尾落账（2026-08-25）：测试归位全批完成 + 三档全检 + 三指标 AFTER

**测试归位（三批 + facade 定型）**：
- protocol 35（33→tests/，3 撞名留 crate）；cli 9 + crypto 5 + auth 1（4 死文件救活，i18n/行为断言对齐）；storage 412（40→pks-storage/tests 绿；331 活 + 38 死→root tests/）。死文件救活暴露并修复：approx/crdt/observer/wal 导入缺失、observer 臆造 ObserverEvent 改真实 ChangeEvent、sm4_encrypt_tests 判定死文件测已删 API（332d750e 删，处置删除）。
- 真 bug 修复：`PaxBlock::rotate_from_rows` row_count 双计数（plan36 重构引入；pks_blocks.rs 显式赋值+push 自增叠加；3 消费方复跑绿）；zset_view 81 测试补 S23.0 fail-closed 后的 admin 授权惯例。
- 抽样运行：14 文件 ~330 测试全绿（--test-threads=2）。

**三档 feature 全检（四档全绿）**：default / no-default / bare+sql-compat / default+sql-full。no-default 首次全检暴露存量缺口：36 测试文件补 `#![cfg]` 门（与生产侧 #[cfg] 对齐）+ 6 文件剥 UTF-8 BOM；sqlparser 0.62 `parse_statements(&mut self)` 签名对齐；pattern_cache 跨 mod helper 引用；ChunkColumn plan32 G0 Shared* 5 变体补 exhaustive match。

**三指标 AFTER（docs/reports/plan34_s6_metrics_after.md，同机同口径 CARGO_BUILD_JOBS=4）**：
| 指标 | BEFORE | AFTER |
|:--|:--|:--|
| touch storage → 增量 build --lib | 2m12s | **1m20s（↓39%）** |
| touch storage → 单 test 目标构建 | 未完成（501 单元 53s 未及 lib） | **14.6s** |
| touch storage → 增量 check --lib | 4.5s | 2.8s |
冷编译无改善（如实）：代码总量不变，README 已写明预期。

**[[test]] 审计**：108 条全健康（87 指向 audit_archive path 属性在）；ci.yml 8 处 --test 引用零缺失；改名文件全部 autodiscovered 无需联动。

**文档清扫**：architecture.md 死链清零（58 处 src/ 路径全数对账到 crates/ 真身或确认 shim；分层图后补物理 crate 布局速查表）；AGENTS.md hooks 路径改 crates/；README 补 workspace 布局与冷编译预期；rename map 双档归档（storage 412 条 + cli/crypto/auth 批 + feature 门清单）。

**S6 余项（夜间窗口）**：dedup/error_handling_boundary 运行验证 + executor/distributed/config/engine/mcp 域运行时验证 + S1 pre-existing 台账清算（embedding 9 / plugin_integration 5 / tests/ 6）。

**死副本收尾（2026-08-25 补）**：§4 清单尾巴 7 个 src/storage 零挂载死副本（bitcask_memory/golden/sm2_gpu_mod/sm2_gpu_step/pattern_cache_unit 五个 tests/ 同名活版本 + bitcask_debug/h1_debug 两个 [[bin]] path 指向 audit_archive 版）函数集逐一对账一致后 git rm，零丢失；删除后 check --lib 绿 + --tests 0 错。至此 src/ 仅余 3 个有意保留的 #[path] engine 测试 + 1 个合法 [[bin]]，**测试归位全批闭合**。
