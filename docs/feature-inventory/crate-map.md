# 功能定位地图（crate → 模块 → 文件）

> **用途**：快速功能定位——"某个功能的代码在哪"。粒度：crate → 模块（目录/文件族）→ 一句话职责；
> 关键单文件点名。不逐行登记全部 2300+ 个 .rs 文件（那是 rustdoc 的事），本图回答"去哪个目录找"。
> **维护规则**：新 crate / 新模块落地时补一行；模块搬家时改行；删除时删行。
> 本图只登记代码位置与职责，不复述架构语义（架构见 [architecture.md](../architecture.md)，
> crate 一句职责见 [crate-responsibilities.md](../crate-responsibilities.md)，两文为稳定层，勿在此镜像）。
> **登记基线**：2026-10-10，以各 crate `src/` 实测目录结构为准。

---

## 0. 仓库顶层速查

| 位置 | 是什么 |
|:---|:---|
| `src/`（根包） | 产品 facade：`lib.rs` 重导出各 crate（`pub use pks_x as x`）+ `main.rs` 二进制入口 + `cli/`（CLI）+ `ffi.rs`（C ABI）+ `k8s/`（探针）+ `i18n/`（多语言）。各域子目录（storage/executor/crypto/…）是薄转发 shim |
| `crates/` | 31 个成员 crate（详见下文 L0~L5 分层） |
| `plugins/` | 3 个外挂插件 crate（obs-prometheus / sec-xinchuang / sec-pqc） |
| `benches/` | 基准与 `benches/reports/` 测量报告（性能数字出处） |
| `tests/`（根包） | 跨域集成测试 + SLT 语料（`tests/slt_corpus_runner.rs` 为契约） |
| `scripts/` | 工程脚本（`check-doc-links.sh` 文档门禁 / `check-repo-registry.sh` 登记册对账 / `fuzz_e_drive.sh` 等） |
| `deploy/` | Dockerfile / K8s manifests / Helm chart |
| `dashboard/` | Web 控制台前端 |
| `plans/` + `docs/plans/` | 计划台账（plan0~61，状态见 [plan-index.md](../plan-index.md)） |
| `docs/` | 全部文档（入口 docs/README.md（GitHub 门户）） |

---

## 1. L0 契约与横切面

### pks-common — 公共契约与基础原语（全仓最底层）

| 模块 | 职责 |
|:---|:---|
| `crates/pks-common/src/error.rs` | `PksError` 统一错误体系（错误码 + 错误链） |
| `crates/pks-common/src/value.rs` / `column_value.rs` / `types.rs` / `decimal.rs` | 值系统（Row/Value/类型/Decimal） |
| `crates/pks-common/src/protocol_types/` | 线上协议类型（`filter/`/`operation/`/`response/` 三子域）：`DsqpOperation` 枚举（宏单源，79 wire 操作名）、`DsqpRequest`/`DsqpResponse` |
| `crates/pks-common/src/entity/`（含 `extended_types/` 扩展类型域） | 实体定义与 Entity Graph（表关系） |
| `crates/pks-common/src/principal.rs` / `principal_ctx.rs` | Principal 主体模型 |
| `crates/pks-common/src/binary_codec/` | 二进制编解码（含深度语义） |
| `crates/pks-common/src/columnar_types/`（含 `typed_column/`） | 列式类型（Arrow 互转底座） |
| `crates/pks-common/src/storage_backend/` | `StorageBackend` trait（后端可插拔契约） |
| `crates/pks-common/src/types.rs` / `value.rs` / `column_value.rs` / `decimal.rs` / `value_impl.rs`（CompactValue/Row trait 实现与辅助方法） | 共享值类型（线上/跨域契约类型下沉地）/ 值系统 / 列值 / Decimal / 值实现 |
| `crates/pks-common/src/wal.rs` / `transaction.rs` / `saga_types.rs` / `change_event.rs` / `pipeline_types/` | WAL 线上契约类型（Plan34 自 storage/wal 下沉）/ 事务 / Saga / 变更事件 / 管道类型 |
| `crates/pks-common/src/backend_utils/` / `storage_config.rs` / `audit_config.rs` / `arch.rs` / `principal.rs` / `principal_ctx.rs`（task-local 请求上下文）/ `lock_util.rs` / `io_util.rs` / `pks_codec.rs` / `i18n/`（错误消息多语言目录，方案 A） | 后端契约纯件（Plan34 自 root src/pks_backend 下沉）/ 存储配置 / 审计配置 / 架构常量 / Principal / 请求上下文 / 锁 / IO / 编解码 / i18n |

### pks-hooks — 统一钩子系统

| 模块 | 职责 |
|:---|:---|
| `crates/pks-hooks/src/lib.rs` | `PksHook` trait（14 挂载点：写 11 含 `before_gate_many` + 读 3）+ `HookCtx`/`AccessCtx` |
| `crates/pks-hooks/src/registry.rs` | `HookRegistry`（注册/触发） |

### pks-plugin-core — 插件系统契约

| 模块 | 职责 |
|:---|:---|
| `crates/pks-plugin-core/src/registry.rs` / `types.rs` | `Plugin` trait + `PluginRegistry` |
| `crates/pks-plugin-core/src/storage_engine.rs` / `index.rs` / `embedding.rs` / `optimizer.rs` / `security.rs` / `observability.rs` / `protocol.rs` / `ext.rs` | 各域插件扩展点（存储/索引/向量化/优化器/安全/可观测/协议/扩展） |

### pks-obs — 运行时可观测性

| 模块 | 职责 |
|:---|:---|
| `crates/pks-obs/src/metrics.rs` | 指标（AtomicU64 无锁） |
| `crates/pks-obs/src/monitoring/` | 监控系统（健康/性能/慢查询；`metrics/` 性能指标收集） |
| `crates/pks-obs/src/net_guard.rs` / `net_guard_core/`（SSRF 防护核心逻辑） | 网络守卫（SSRF 防护） |
| `crates/pks-obs/src/k8s/` | K8s 探针支撑 |

### pks-config — 配置域

| 模块 | 职责 |
|:---|:---|
| `crates/pks-config/src/hierarchy.rs` / `env_override.rs` / `merge.rs` / `override.rs` / `override_types.rs` / `subconfigs.rs` | 配置层级 / 环境变量覆盖 / 合并策略 / 覆盖 / 覆盖类型 / 子配置集 |
| `crates/pks-config/src/cluster.rs` | 集群配置（mode=Coupled/Disaggregated 等） |

---

## 2. L1 独立引擎层

### pks-crypto — 国密全栈

| 模块 | 职责 |
|:---|:---|
| `crates/pks-crypto/src/crypto/` | SM2/SM3/SM4/SM9 全套（子域 `sm2/` `sm3/` `sm4/` `sm9/` + big_int/field/ec/ec_jacobian（SM2 Jacobian 射影坐标，plan21 Phase C）/kdf/safegcd/hedged_nonce + sm_api_gpu 批量计算）。crypto-gm feature 门控 |

### pks-format — 盘上格式

| 模块 | 职责 |
|:---|:---|
| `crates/pks-format/src/pax/` | PAX 盘上格式 v5 编解码 |
| `crates/pks-format/src/bloom.rs` / `idx.rs` / `siphash.rs`（稳定键）+ `siphash_probe.rs`（探针）/ `constants.rs` / `error.rs` | Bloom / 索引格式 / SipHash / 格式常量 / 格式错误 |

### pks-bitcask — L0 热区行缓冲（PaxBackend 的行缓冲，非独立 KV 引擎）

| 模块 | 职责 |
|:---|:---|
| `crates/pks-bitcask/src/bitcask/engine/` | 核心引擎：insert（single/many）/ get / scan / direct_scan / namespace_mgmt；引擎内核域 `journal/`（journal 段管理）+ `vlog/`（value log）+ `format/`（盘上编码）+ `index/`（索引）+ `field_index/`（字段→位图） |
| `crates/pks-bitcask/src/bitcask_backend/` | `BitcaskBackend`（StorageBackend 实现：backend_impl/ + insert/ + scan/ + update/ + txn_journal/ + serialize/ 六域） |
| `crates/pks-bitcask/src/region/` | Region 分片（RegionManager，append-before-index 即 WAL） |
| `crates/pks-bitcask/src/secure_record/` | SM4-GCM 行级加密（codec/gmcrypto_provider/internal_provider） |
| `crates/pks-bitcask/src/crypto_guard/` | 加密守卫（seal/open value bytes） |
| `crates/pks-bitcask/src/bloom.rs` | Bloom 过滤器 |
| `crates/pks-bitcask/src/camal_tuner/` | CAMAL 自适应调优 |
| `crates/pks-bitcask/src/crdt.rs` / `crdt_merge.rs` | CRDT 与合并语义 |
| `crates/pks-bitcask/src/gc_worker/` | GC 后台 |
| `crates/pks-bitcask/src/storage_strategy/` / `value_compress.rs` / `core.rs` / `crdt_merge.rs` | 存储策略 / value 压缩 / 引擎核心件 / CRDT 合并语义 |

### pks-fulltext — 全文检索

| 模块 | 职责 |
|:---|:---|
| `crates/pks-fulltext/src/bm25/` | BM25/BM25L/BM25+/BM25F + 倒排索引 |
| `crates/pks-fulltext/src/tokenizer/` | 自适应中文分词（AC 自动机 + PMI 共现 + unigram 兜底） |

### pks-gpu — GPU 加速

| 模块 | 职责 |
|:---|:---|
| `crates/pks-gpu/src/gpu/`（含 `buffer_ops/`） | Vulkan compute（批量距离/BM25/扫描过滤），`GpuExecutorRouter` 阈值路由，无 GPU 回退 CPU |

---

## 3. L2 存储 / 协议 / feature crate

### pks-storage — PaxBackend PAX 列存引擎

| 模块 | 职责 |
|:---|:---|
| `crates/pks-storage/src/pax_backend/` | 引擎主体，内域：backend_impl（insert/update/delete）+ backend_helpers（辅助函数/方法实现）+ pax_table（PAX 表管理）+ pax_table_scan（扫描）+ pax_table_write（写缓冲与 rotate）+ pax_table_aggregate（列级聚合下推）+ pax_blocks（列块）+ pax_lazy_stream（plan37 lazy 并行解码流）+ pax_scan_filter（scan_filtered 子函数拆分）+ hot_region（热区 ref+TTL+EWMA）+ wal_codec（WAL entry 纯二进制编解码）+ speculative_columns（投机列拼装，喂-拼-取-弃）+ utils |
| `crates/pks-storage/src/wal/` | `group_commit.rs`（GroupCommitWal——分布式入口唯一 WAL 的实现体）+ group_commit_batch（批量快路径）+ reader |
| `crates/pks-storage/src/tiered_store/` | 冷区可插拔后端（`backends/`：LocalFile/ObjectStore/Remote 实现集合 + SharedWal） |
| `crates/pks-storage/src/zone_map.rs` | Zone Map 统计索引 |
| `crates/pks-storage/src/filter_optimizer/` | 四级瀑布过滤优化（决定扫哪些 Block） |
| `crates/pks-storage/src/aeris_filter.rs` | Aeris 自适应范围过滤器 |
| `crates/pks-storage/src/alt_index/` / `field_index/` | ALT-Index 混合索引 / 字段索引 |
| `crates/pks-storage/src/pax_compress/`（`encoding/`：Per-column 自适应编码 RLE/Delta/Bit-Packing/Dictionary）/ `pax_double_buffer.rs` / `pax_incremental/` / `pax_parallel.rs` | 列压缩 / 双缓冲 / 增量维护 / 并行扫描 |
| `crates/pks-storage/src/saga/` | Saga 补偿事务执行器 |
| `crates/pks-storage/src/sandbox.rs` / `sandbox/` | 安全沙箱（操作白名单/表级权限/QPS） |
| `crates/pks-storage/src/observer.rs` / `observe.rs` | 变更事件（Observe/Subscribe 底座） |
| `crates/pks-storage/src/pipeline_core/` | 加密/压缩/WAL 原语库（装饰器栈已不接生产，见 architecture.md built-but-not-wired） |
| `crates/pks-storage/src/adaptive_cache.rs` / `ttl.rs` / `text_dedup.rs` / `column_chunk_secure.rs` / `zset_view.rs` | 自适应缓存 / TTL / 文本去重 / 列块加密 / ZSet 视图 |
| `crates/pks-storage/src/table/`（表级组合根）/ `columnar_store/`（列存引擎，SIGMOD'26 L3 思想适配；`block/` 列块存储单元 + `table/`）/ `field_index/`（field_value→记录位图索引） | 表组合 / 列存 / 字段索引 |
| `crates/pks-storage/src/pax_incremental/`（v3.8 增量检查点+双缓冲 PaxBlock）/ `pax_double_buffer.rs` / `pax_parallel.rs` / `observe.rs`（变更事件 Observe/Subscribe 底座） | 增量/双缓冲/并行/观察者 |

### pks-protocol — DSQP wire 协议运行时

| 模块 | 职责 |
|:---|:---|
| `crates/pks-protocol/src/validate.rs` | 请求校验 |
| `crates/pks-protocol/src/rate_limiter.rs` | 限流 |
| `crates/pks-protocol/src/idempotency_cache.rs` | 幂等缓存（moka，有界+TTL） |
| `crates/pks-protocol/src/system_tables.rs` | 系统表守卫（IMMUTABLE_TABLES 等） |

### pks-sql-compat — SQL 方言兼容层

| 模块 | 职责 |
|:---|:---|
| `crates/pks-sql-compat/src/parser/`（含 `rewrite_copy/` COPY 方言改写 + `rewrite_files/` 文件读取改写）+ `translator/` + `translator_filters/` | SQL 解析 → DSQP 方言归一翻译 |
| `crates/pks-sql-compat/src/functions.rs` + 函数族模块 | SQL 函数扩展主模块（类型系统配套函数面入口） |
| `crates/pks-sql-compat/src/math_functions/` / `date_functions/` / `decimal_functions.rs` / `jsonb_functions.rs` / `array_enum_uuid_functions.rs` / `spatial_functions.rs` / `vector_sql_functions.rs` | 兼容函数族（数学/日期/Decimal/JSONB/数组枚举 UUID/空间/向量） |
| `crates/pks-sql-compat/src/jsonpath_functions.rs` | PG jsonpath 求值器 + `jsonb_path_*` 五函数（plan63 批 C，2026-10-16；Dec 精确十进制/JVal 求值域/词法解析器/求值器/PG jsonb 文本渲染器非门控 + UDF 桥门控；代录同事 WIP——crate-map 门拦提交时按模块 //! 头注释补行） |
| `crates/pks-sql-compat/src/tsvector_functions.rs` | PG 全文检索 tsvector 求值族（plan68 第一批）：`to_tsvector([config,] text\|json\|jsonb)` / `json_to_tsvector` / `jsonb_to_tsvector`；tsvector 按文本承载（PG `'lexeme':pos` 形态），不做倒排/通用词典框架，只实现语料覆盖的 simple/english 两词典；分词器+词典+JSON 遍历计价器非门控 + UDF 桥门控（代录同事 plan68 WIP——crate-map 门拦提交时按模块 //! 头注释补行，同 jsonpath 行惯例） |
| `crates/pks-sql-compat/src/json_value_render.rs` | ScalarValue → PG JSON 文本渲染（plan65 S14：json 紧凑 / jsonb 空格双口径、List/Struct 递归、json 保原文、NaN/±Infinity 带引号；供 json_agg 翻译层与 row_to_json 命名对象共用） |
| `crates/pks-sql-compat/src/json_populate_render.rs` | populate_record 列值 PG 类型化渲染（plan65 S16：int[] 族 JSON→PG 数组文本、json/jsonb/text/数值/布尔分型、全空嵌套收缩、PG 数组文本再解析；`__pks_cols2` 带型提示编解码） |
| `crates/pks-sql-compat/src/like_escape.rs` / `normalize.rs` / `regex_backref.rs` / `substring_similar.rs` | PG 正则/模式族四模块（b9c399140+67f070b52 批次）：LIKE/ILIKE 任意 ESCAPE 转义 UDF；`normalize(text[,form])` Unicode 规范化四形态；regex crate 不支持的 backref/lookaround 桥；`SUBSTRING ... SIMILAR/FROM` 子串提取 + `SIMILAR TO` 运算符（对齐 PG similar_escape 算法）（crate-map 门拦提交时按 //! 头注释代录补行） |
| `crates/pks-datafusion/src/regexp_match_all_table_fn.rs` | `pks_regexp_match_all(text, pattern[, flags])` 表函数（setof 形态，正则全量匹配行展开）（crate-map 门拦提交时按 //! 头注释代录补行） |
| `crates/pks-flight/src/lib_util.rs` | Flight SQL 服务装配与 serve 循环（build_server/serve——bin 与集成测试共用；2026-11-04 立 crate，`flight-sql` feature 门控） |
| `crates/pks-sql-compat/src/math_functions/pg_input_functions.rs` | PG 输入校验函数族 `pg_input_is_valid` / `pg_input_error_info`（BATCH-95：65 类型分派校验器 + 标量 UDF + 4 列 SRF；PG 文案逐字对齐，199 条语料钉住单测；reg*/aclitem 名称解析诚实降级） |
| `crates/pks-sql-compat/src/lib_impl/` | lib.rs 实现域（plugin 路径 = pgwire/MCP，只有 DSQP 执行层无 DataFusion）：`ddl` / `dml_enh`（转译器表达不了的 DML 引擎原语等价编排）/ `merge`（MERGE INTO 编排）/ `update_semantics`（plan62 F-03：0 行命中 no-op + 赋值列校验）/ `plugin` / 集成测试 |

### pks-datafusion — DataFusion 集成

| 模块 | 职责 |
|:---|:---|
| `crates/pks-datafusion/src/pks_provider/`（含 `dml_impls/` DML 执行域）+ `pks_scan_exec/` | `PksTableProvider`（DataFusion 扫描接入 + 表达式下推） |
| `crates/pks-datafusion/src/copy_engine/` | 导入/本地化引擎（`__foreign_tables` 系统表宿主） |
| `crates/pks-datafusion/src/mapping_engine/` / `migration_tasks/`（迁移生命周期管理，Plan3 五）/ `migration_executor.rs` / `migration_scheduler/`（cron 定时触发迁移，Plan3 七）/ `verification/`（迁移后源↔目标一致性验证，Plan3 六） | 映射模板 / 迁移任务 / 迁移执行 / 调度 / 迁移验证 |
| `crates/pks-datafusion/src/router/` / `router_utils/` / `router_projection.rs` | SQL 路由（MATERIALIZED 标记、combo 路由） |
| `crates/pks-datafusion/src/arrow_conv/` / `file_reader/`（文件解析，Phase 2-1）/ `read_csv_table_fn/`（含 `promote/`：类型推断与 schema 提升） / `read_parquet_table_fn.rs` / `read_arrow_table_fn.rs` / `read_json_table_fn.rs`（read_json/_auto UDTF） | Arrow 转换 / 文件读取 / CSV·Parquet·Arrow·JSON 表函数 |
| `crates/pks-datafusion/src/pks_scan_exec/`（plan29 PKS 列直出流式 ExecutionPlan）/ `context/`（PksSessionContext 封装 DataFusion 并注册 PKS 表）/ `semi_join_build_side.rs`（plan38 S7 semi/anti join build 侧纠正）/ `projection_in_subquery.rs`（uncorrelated IN→LeftMark 上提）/ `dml_safe_cse.rs`（DML 安全 CSE 包装） | 流式扫描 / 会话上下文 / join 优化规则 ×3 |
| `crates/pks-datafusion/src/mysql_type_bridge/`（MySQL 类型桥，含 `text_rewrite/` 文本预处理）/ `foreign_provider.rs` / `txn_session_registry.rs` / `context/`（PksSessionContext）/ `cache.rs` / `recursive_depth_guard.rs`（递归深度护栏） | MySQL 类型桥 / 外部表 provider / 事务会话注册 / Context / 缓存 / 递归护栏 |
| `crates/pks-datafusion/src/check_estimated_rows_table_fn.rs` | PG 回归辅助表函数 `check_estimated_rows`（plan63 批 E：SQL→(estimated, actual) 单行对拍，pg-regress 扩展统计验证用） |
| `crates/pks-datafusion/src/pg_json_agg.rs` | PG `json_object_agg` / `jsonb_object_agg` 聚合 UDAF（plan65 S13：插入序、NULL key 跳过、json/jsonb 双输出格式、DISTINCT 自去重） |
| `crates/pks-datafusion/src/pg_row_json.rs` | 子查询别名复合行的 JSON 聚合 UDAF（plan65 S14：`pks_json[b]_agg_named`——列名清单 + 逐列值组对象数组，json 紧凑 / jsonb 空格） |
| `crates/pks-datafusion/src/pg_sequence_parameters_table_fn.rs` | PG 表函数 `pg_sequence_parameters(regclass)`（plan65 序列批，2026-10-22：按序列 OID 返回单行参数 start/min/max/increment/cycle/cache/类型 OID；数据源 `PksDb.sequences` 与 `pg_sequences` 视图同源，序列不存在报 PG 原文 `relation "x" does not exist`） |
| `crates/pks-datafusion/src/timestamptz_micros_cast.rs` | plan70 ③ BC→timestamp 范围修复——`TimestamptzMicrosCastRule` 优化器规则把 timestamptz 的 `ns` cast 目标重写到 `µs`（含 `retarget_timestamptz_cast_ns_to_us`），消除 BC/远年 Date32→Timestamp(ns) i64 范围溢出（引擎规范类型本就微秒） |

### feature crate 一览（一行一 crate）

| crate | 位置 | 职责 |
|:---|:---|:---|
| pks-vector | `crates/pks-vector/src/storage/vector/` | 向量检索全家桶：hnsw（+hnsw_ops）/ diskann（Vamana）/ ivf_pq / ivf2 / crack_ivf / pdx_layout / sq / engine_router（GPU 路由）/ hybrid_optimizer / id_compression / quotient_filter（商过滤器） / graph_vector / graph_gnn_rag / semantic_cache / self_learning（ESTune/SEFRQO/NeurDB 等学习器）/ litune / quake_adaptive / svfusion / transql / store（VectorStore）/ persist.rs（HNSW 持久化） |
| pks-graph | `crates/pks-graph/src/storage/` | GraphStore CSR 底座（csr/query/cypher_parser/pattern/pattern_engine/persist）+ `kg_reasoner/` / `graph_rag/` / `auto_embed/`（各自目录化）+ graph_stream（HourglassSketch 图流摘要）；`plugin/`（图域插件层，Plan34 S3-a2，含 embedding_impl） |
| pks-spatial | `crates/pks-spatial/src/rtree/` | R-Tree 空间索引（geom/types/build_str/search）+ `rtree_plugin.rs` |
| pks-approx | `crates/pks-approx/src/` | 近似查询引擎：`approximate_query/`（近似查询核心）+ `approx_query_cache/`（AI Query Approximation 缓存，SIGMOD 2026） |
| pks-matview | `crates/pks-matview/src/` | 物化视图增量维护：`materialized_view/`（基于 Observer 事件系统）+ `materialized_view_helpers/`（增量更新逻辑）；zset_view 在 pks-storage |
| pks-learned-index | `crates/pks-learned-index/src/storage/` | 学习型索引（`learned_index/` + `learned_index_pla/`（Partial 成熟度）：PLA/LIPP/HIRE/Walden） |
| pks-ai | `crates/pks-ai/src/agent_memory.rs` | Agent 记忆引擎（remember/recall/forget） |

---

## 4. L3 执行 / 分布式 / 认证

### pks-executor — 查询执行器

| 模块 | 职责 |
|:---|:---|
| `crates/pks-executor/src/dispatch/` | DSQP dispatch 主路由（操作 → 执行） |
| `crates/pks-executor/src/dispatch_guard.rs` / `dispatch_validate.rs` | 权限闸门（fail-closed：无 Authorizer 时 DML 拒绝）/ dispatch 入口参数校验 |
| `crates/pks-executor/src/actuate/`（外部动作：webhook/触发器，含 actuate_helpers.rs）| Actuate 操作族（控制设备/触发服务） |
| `crates/pks-executor/src/dispatch_post/` | 后置处理（ChangeEvent 分发 + 请求层审计，`dispatch_post.rs` 全操作审计） |
| `crates/pks-executor/src/select/` | 查询执行（scan_filtered_optimized 接 filter_optimizer；run_on_query/run_before_scan/run_on_result 读路径钩子） |
| `crates/pks-executor/src/select_postprocess.rs` / `select_gsi.rs` | select 后处理 / GSI（全局二级索引）选路 |
| `crates/pks-executor/src/insert/` / `update/`（update.rs 目录化 1:1 下沉）/ `delete.rs` | 三路 DML |
| `crates/pks-executor/src/aggregate/` / `join/`（Hash Join / Left Hash Join）/ `compound/`（$or/$and/$not 复合条件）/ `execution/`（FFX 向量化执行引擎） | 聚合 / JOIN / 复合查询 / 向量化执行 |
| `crates/pks-executor/src/pipeline/`（Pipeline/Saga 工作流与事务编排）/ `columnar_ops/`（列存表创建/插入/扫描，含 `pax_query/` PAX 查询引擎）/ `arrow_util/`（v1.6 S4 Arrow IPC 载荷编码，payload_formats feature）/ `dedup_graph_altindex_camal/`（去重/图扩展/ALT-Index/CAMAL 调优杂项域） | Pipeline 编排 / 列存操作 / Arrow 工具 / 杂项操作域 |
| `crates/pks-executor/src/learning.rs`（表级学习状态管理）/ `globals.rs`（进程级全局状态）/ `executor.rs`（Executor 主体）/ `storage.rs` / `protocol.rs` / `plugin.rs` / `utils.rs` | 学习状态 / 全局态 / 执行器主体 / 存储句柄 / 协议件 / 插件件 / 工具 |
| `crates/pks-executor/src/transaction/` | 事务（TxnWorkspace OCC + 写写 2PL + 保存点） |
| `crates/pks-executor/src/intent_gate/` | 意图闸门（meta.why / confirm_token / 审批） |
| `crates/pks-executor/src/audit/` | 审计（`audit_log/` 含 AuditLogManager + SM3 哈希链 + retention GC；audit_table.rs 维护 `__audit_log`） |
| `crates/pks-executor/src/cache/` | 结果缓存 + 指纹（cache_manager.get_result） |
| `crates/pks-executor/src/agent_memory.rs` + `agent_memory_helpers.rs` / `auto_embed.rs` / `call.rs` / `graph_ops.rs` / `graph_query.rs` / `graph_rag.rs` / `kg_ops.rs` / `kg_reasoning.rs` | AI 记忆 / 自动向量化 / call 算子 / 图操作 / Cypher 图查询 / GraphRAG / KG 三元组 / KG 推理 |
| `crates/pks-executor/src/vector_ops/` / `vector_search.rs` / `diskann_ops.rs` / `hybrid_search.rs` | 向量操作 / 向量检索 / DiskANN / 混合检索（RRF） |
| `crates/pks-executor/src/spatial_ops/` / `paper_ops/` | 空间操作 / 论文算子入口 |
| `crates/pks-executor/src/secondary_index/` / `sql_index.rs` / `sql_index_expr.rs` / `select_gsi.rs` / `referential.rs` | 二级索引（权威持久化 delta 增量）/ SQL 索引 / GSI / FK 引用完整性 |
| `crates/pks-executor/src/field_security.rs` / `column_security_hook.rs` | 字段脱敏（列脱敏）/ ColumnSecurityHook（on_result 列级权限） |
| `crates/pks-executor/src/backup_helpers/` / `backup_ops.rs` / `backup_v3_sections/` + `backup_v3_sections.rs` | 备份恢复（PKSB v3） |
| `crates/pks-executor/src/admin/` | 管理操作（stats/alter 等） |
| `crates/pks-executor/src/state/` | executor 状态（持有 metrics: MonitoringSystem + column_security） |
| `crates/pks-executor/src/planner/` / `pipeline/` / `table_lock.rs` / `write_buffer.rs` / `trace_id.rs` / `uid.rs` / `entity_persist.rs` | 计划生成 / Pipeline 编排 / 跨请求表锁 / 写缓冲 / 链路追踪 / UID / 实体持久化 |

### pks-distributed — 分布式层

| 模块 | 职责 |
|:---|:---|
| `crates/pks-distributed/src/replication/`（含 `replicate/` 复制内域） | Raft 复制（replicate_batch：ParallelRaft Phase 2，本地 fsync ∥ 网络复制） |
| `crates/pks-distributed/src/raft_log/`（含 `store/`） | RaftLogStore（raft_log.dat + raft_state.dat + 后台 fsync） |
| `crates/pks-distributed/src/state_machine/` | Raft 状态机 apply / 快照 |
| `crates/pks-distributed/src/remote_backend/`（`routing/` 路由实现 + `storage_impl/` 存储实现，目录化下沉） | `RemoteShardBackend`（DML 按 shard 路由 / DDL 走 Raft 日志；leader_dml 权限闸门挂载点） |
| `crates/pks-distributed/src/shared_wal/` | SharedWal trait（Phase1/2 Local / Phase3 Palf）+ 攒批钩子调用点 |
| `crates/pks-distributed/src/wal_hook.rs` | `WalReplicationHook::on_batch_flushed`（Multi-Raft 按 shard 分组复制） |
| `crates/pks-distributed/src/shard_router/` / `shard_split/` | ShardRouter / 分片分裂合并 |
| `crates/pks-distributed/src/two_phase/`（含 `coordinator/` 协调器域） | 2PC 跨分片事务（Prepare/Commit/Abort + CommitLog） |
| `crates/pks-distributed/src/cdc/` | CDC 变更捕获（ObserverSystem → CdcChangeSet） |
| `crates/pks-distributed/src/stateless_compute/` | 无状态计算节点（存算分离） |
| `crates/pks-distributed/src/block_persistence.rs` | BlockPersistence SharedWal 后端（Phase3 全局 LSN） |
| `crates/pks-distributed/src/election.rs` / `leader_lease.rs` / `leader_redirect.rs` / `membership.rs` / `hlc.rs` / `scaler.rs` / `snapshot.rs` | 选举 / 读租约（Lease Read/ReadIndex/Redirect）/ 重定向 / 成员管理 / HLC / 弹性伸缩 / 快照 |
| `crates/pks-distributed/src/grpc_node_client/` / `grpc_transport/`（节点间 Raft 复制网络层）/ `transport/`（传输抽象域）/ `proto/`（proto 编解码域）/ `runtime/`（分布式运行时顶层集成层）/ `node_auth.rs` | gRPC 节点通信 / 传输 / proto / 运行时 / 节点间认证（SM9，opt-in） |
| `crates/pks-distributed/src/reconciliation.rs` | ReconciliationHook（after_batch 对账探测） |
| `crates/pks-distributed/src/compute_cache.rs` / `cxl_memory.rs` / `tiered_rpc.rs` / `background.rs` / `faulty_transport.rs` / `w3c_trace.rs` / `txn_id.rs` | 计算节点缓存 / CXL 内存池 / 分层 RPC / 后台任务 / 故障注入传输 / W3C 追踪 / 事务 ID |

### pks-auth — 认证与授权

| 模块 | 职责 |
|:---|:---|
| `crates/pks-auth/src/rbac/` | RBAC 角色×操作矩阵 |
| `crates/pks-auth/src/rls.rs` | RLS 租户过滤（apply_rls_filters） |
| `crates/pks-auth/src/rls_policy.rs` | SQL 声明式行级安全策略（CREATE/DROP POLICY 注册表 `SqlPolicyRegistry` + 编译后谓词树 `PolicyExpr` 存储求值；强制点在 pks-engine RlsHook（`SqlRlsGate` 查表盖静态策略），sqlparser 翻译桥 `compile_policy_expr` 在 pks-datafusion router，BATCH-78） |
| `crates/pks-auth/src/owner_stamp/` | 归属章默认行级安全（`_pks_owner` 系统列 + strip-then-inject） |
| `crates/pks-auth/src/column_security.rs` | 列级权限（(table,column)→allowed_roles） |
| `crates/pks-auth/src/sm9_auth/` / `sm9_node.rs` | SM9 用户会话认证 / 节点认证 |
| `crates/pks-auth/src/jwt_oauth/` / `session/`（L0 会话层：网络路径认证结果缓存）/ `identity_group/`（身份组：一个用户身份的多个 agent 共享行可见性）/ `user_registry/`（用户目录：多用户凭证与身份↔角色绑定运行时缓存） | JWT/OAuth 外部 IdP 桥 / 会话 / 身份组 / 用户注册 |
| `crates/pks-auth/src/principal_context.rs` / `sm9_node.rs` | Principal 请求上下文（已认证身份沿调用链传到 storage 层）/ SM9 节点间认证（P3 分布式通信签名） |
| `crates/pks-auth/src/principal.rs` / `principal_context.rs` | 主体与上下文 |

---

## 5. L4/L5 装配与协议出口

### pks-engine — 引擎装配层

| 模块 | 职责 |
|:---|:---|
| `crates/pks-engine/src/builder/` | PksDb builder（HookRegistry 挂载 + `enable_unified_hooks()`） |
| `crates/pks-engine/src/hooks/adapters/` | 16 个 PksHook 适配器（Authz/Freshness/IntentDefense/AuditLeader/AuditNode/AuditValue/RaftFlow/AccessLog/HotRegion/Cdc/JwtAuth/Rls/OwnershipGate/AlertWebhook/QueryAudit/Masking）；rls/ 目录另含 SQL 策略门 `sql_policy_gate.rs`（RlsHook 经 SqlRlsGate 读 CREATE POLICY 注册表，BATCH-78） |
| `crates/pks-engine/src/db_api.rs` / `db_async.rs` / `db_construct.rs` / `db_ddl.rs` / `db_drop.rs` / `db_backup.rs` / `db_distributed.rs` | PksDb API 面（执行/DDL/删表/备份/分布式） |
| `crates/pks-engine/src/db_snapshot.rs` | 文件级快照 AS OF（plan64：snapshot_table/snapshot_all 显式采集 + scan_table_as_of 快照读 + 周期调度装配） |
| `crates/pks-engine/src/plugin/` | 插件安装（storage.rs / index_impl/ 含 rtree） |
| `crates/pks-engine/src/vector_persist.rs` | HNSW 持久化接线（flush/recover_from_disk） |
| `crates/pks-engine/src/table_stats.rs` | 表级/列级统计注册表（plan64 切片5：`ANALYZE [table]` 收集列 min/max/null_count/distinct_count，DashMap 内存 + `table_stats.json` 落盘重启恢复；pks-datafusion `PksTableProvider::statistics()` 消费填充 DF ColumnStatistics） |
| `crates/pks-engine/src/learner.rs` / `learning_persist.rs` / `memory_arbiter.rs` / `sequence.rs` / `alter.rs` / `table_handles.rs` / `config_holder.rs` / `engine_config/` | 学习器 / 学习快照持久化 / 内存仲裁 / 序列 / 加列改名 / 表句柄 / 配置持有 / 引擎配置域 |

### pks-mcp — MCP/HTTP 入口

| 模块 | 职责 |
|:---|:---|
| `crates/pks-mcp/src/server/` | MCP server（registry.rs 工具注册 / rmcp_engine.rs / tools*/ 各族工具含 tools_translate）；`dsqp_test_support.rs` 测试支撑件 |
| `crates/pks-mcp/src/http/` | HTTP 面（router.rs / admin_api.rs / admin_api_ext.rs / session_rpc.rs / server.rs） |
| `crates/pks-mcp/src/http_dsqp.rs` / `http_sql.rs` / `http_session.rs` / `http_security.rs` / `http_tls.rs` / `http_static.rs` / `http_helpers.rs` | DSQP 端点 / SQL 端点 / 会话 / API Key 认证 / TLS / 静态资源 / 响应构造 |
| `crates/pks-mcp/src/sm9_auth_middleware.rs` | SM9 认证中间件（run_on_access 5 阶段） |
| `crates/pks-mcp/src/admin/` | 管理 API：health_status/cache_advice/cluster + `users/`（用户与凭证，plan31 2.1）+ `import/`（导入/联邦查询/映射模板/迁移四域 handler）+ `export/`（数据导出）+ `migration/`（/api/migration/*，Plan3） |
| `crates/pks-mcp/src/sql_http_handler.rs` | SQL HTTP 处理 |

### 线协议三面（传统 C/S 兼容）

| crate | 位置 | 职责 |
|:---|:---|:---|
| pks-pgwire | `crates/pks-pgwire/src/` | PostgreSQL wire：`encode.rs`（protocol 编码）/ `handlers/`（认证 + 简单/扩展查询）/ `pg_catalog.rs`（SQL 系统表）/ `serve.rs`（快路径点查） |
| pks-resp | `crates/pks-resp/src/` | Redis RESP：`codec.rs`（RESP2/3 编解码）/ `structures/`（Hash/List/Set/ZSet 编码与底层读写）/ `handlers.rs`（命令分发）/ `commands_ext/`（Hash/List/Set/ZSet/TTL/字符串/Bitmap/HLL 扩展，138 命令面）/ `blocking.rs`（BATCH-131 BLPOP/BRPOP 等待注册表）/ `watch.rs`（BATCH-132 WATCH CAS 全局 key 版本表）/ `serve.rs` |
| pks-mywire | `crates/pks-mywire/src/` | MySQL wire：`protocol.rs`（文本协议）/ `auth.rs`（mysql_native_password）/ `exec.rs`（SELECT 双路快路径）/ `dialect_rewrite.rs`（MySQL 方言文本改写，BATCH-140）/ `serve.rs` |

### 并发/仿真测试基建

| crate | 位置 | 职责 |
|:---|:---|:---|
| pks-loom-models | `crates/pks-loom-models/src/` | Loom 确定性仿真模型六件：`wal_group_commit.rs` / `batch_window.rs` / `raft_replication.rs` / `occ_txn_journal.rs` / `txn_journal_full.rs` / `broken_vs_cas.rs` |
| pks-deterministic-sim | `crates/pks-deterministic-sim/src/` | FoundationDB 式确定性全集群仿真（raft.rs） |

---

## 6. plugins/ 外挂插件

| crate | 职责 |
|:---|:---|
| plugins/obs-prometheus | Prometheus 指标导出：`exporter.rs`（0.0.4 文本格式导出器）+ `plugin.rs` |
| plugins/sec-xinchuang | 信创合规增强（hedged nonce / safegcd / dudect / openHiTLS KAT） |
| plugins/sec-pqc | 后量子密码骨架：`ml_kem.rs`（ML-KEM FIPS 203 接入点，未实现 Plan17 §S17.3）/ `id_ml_kem.rs` / `ml_dsa.rs` / `sm2mlkem768.rs` / `plugin.rs`（预研件，默认关） |

---

## 7. 按功能找代码（反查索引）

| 想找… | 去… |
|:---|:---|
| 权限闸门（写路径最终位置） | `crates/pks-distributed/src/remote_backend/`（leader_dml 开头）+ `crates/pks-engine/src/hooks/adapters/`（AuthzHook） |
| WAL / Group Commit | `crates/pks-storage/src/wal/group_commit.rs` |
| 崩溃恢复 | bitcask append-before-index（`crates/pks-bitcask/src/region/`）+ Raft log（`crates/pks-distributed/src/raft_log/`） |
| 审计日志（SM3 链） | `crates/pks-executor/src/audit/audit_log/` |
| 访问记录（认证前） | `crates/pks-engine/src/hooks/adapters/access_log.rs` + `crates/pks-mcp/src/sm9_auth_middleware.rs` |
| RLS / 归属章 | `crates/pks-auth/src/rls.rs` + `crates/pks-auth/src/owner_stamp/` |
| 列级权限 / 脱敏 | `crates/pks-auth/src/column_security.rs` + `crates/pks-executor/src/field_security.rs` |
| HNSW / 向量检索 | `crates/pks-vector/src/storage/vector/hnsw/` |
| DiskANN（Vamana L 队列） | `crates/pks-vector/src/storage/diskann/` |
| BM25 / 中文分词 | `crates/pks-fulltext/src/bm25/` + `crates/pks-fulltext/src/tokenizer/` |
| PAX 列存 / Zone Map | `crates/pks-storage/src/pax_backend/` + `crates/pks-storage/src/zone_map.rs` |
| 热区↔冷区升迁降级 | `crates/pks-storage/src/pax_backend/`（hot_region）+ `crates/pks-storage/src/tiered_store/` |
| 投机列拼装（SpeculativeColumns） | `crates/pks-storage/src/pax_backend/`（speculative_columns.rs） |
| Sage / Pipeline 事务 | `crates/pks-storage/src/saga/` + `crates/pks-executor/src/transaction/` |
| 意图闸门（meta.why/confirm_token） | `crates/pks-executor/src/intent_gate/` |
| 系统表（__audit_log 等） | `crates/pks-protocol/src/system_tables.rs` + 各宿主模块（见 architecture.md 系统表清单） |
| SQL 兼容（解析/翻译） | `crates/pks-sql-compat/src/parser/` + `translator/` |
| DataFusion 接入 | `crates/pks-datafusion/src/pks_provider/` |
| MCP 工具面 | `crates/pks-mcp/src/server/tools*` |
| 五协议面入口 | `crates/pks-mcp/src/`（HTTP/MCP）· `crates/pks-pgwire/src/` · `crates/pks-resp/src/` · `crates/pks-mywire/src/` |
| 国密 SM2/SM3/SM4/SM9 | `crates/pks-crypto/src/crypto/` |
| 盘上格式 v5 | `crates/pks-format/src/pax/` |
| Raft 复制 / Multi-Raft | `crates/pks-distributed/src/replication/` + `wal_hook.rs` |
| 2PC 跨分片 | `crates/pks-distributed/src/two_phase/` |
| 无状态计算节点 | `crates/pks-distributed/src/stateless_compute/` |
| 钩子挂载点定义 | `crates/pks-hooks/src/lib.rs`（14 挂载点） |
| 物化视图增量维护 | `crates/pks-matview/src/` |
| R-Tree 空间索引 | `crates/pks-spatial/src/rtree/` |
| 图/KG/Cypher | `crates/pks-graph/src/storage/`（graph_store） |
| Agent 记忆 | `crates/pks-ai/src/agent_memory.rs` |
| 学习型索引 | `crates/pks-learned-index/src/storage/` + `crates/pks-vector/src/storage/vector/self_learning/` |
