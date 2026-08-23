# PKS-DB 模块依赖测绘报告（dep_map）

- 生成：2026-08-23 16:32:33，由 `scripts/dep_map.sh` 自动产出（纯 grep，零 cargo）
- 用途：Plan 34 workspace 拆分的数据源；口径与局限见脚本头注释
- 判定：**生产边** = 非 `*_tests.rs` 文件中的 `crate::<mod>::` 引用；**测试边** = `*_tests.rs` 文件

## ① 顶层模块依赖矩阵（格式：`目标`(生产数/测试数)，按生产数降序，每模块 top 14）

**auth** →
  `error`(30/0)  
  `storage`(22/0)  
  `entity`(20/0)  
  `engine`(15/0)  
  `crypto`(15/0)  
  `protocol`(6/0)  
  `executor`(6/0)  
  `hooks`(2/0)  
  `mcp`(1/0)  

**cache** →
  `protocol`(7/5)  
  `storage`(2/4)  
  `datafusion`(2/0)  
  `auth`(2/0)  

**cli** →
  `auth`(4/0)  
  `(根重导出)`(2/2)  
  `protocol`(1/0)  
  `engine`(1/0)  

**config** →
  `storage`(8/1)  
  `error`(5/1)  
  `distributed`(2/0)  
  `auth`(2/0)  

**crypto** →
  `error`(32/7)  
  `storage`(10/6)  
  `(根重导出)`(4/0)  

**datafusion** →
  `error`(81/0)  
  `storage`(59/0)  
  `auth`(34/0)  
  `engine`(25/0)  
  `entity`(21/0)  
  `sql_compat`(10/0)  
  `protocol`(10/0)  
  `net_guard`(1/0)  
  `crypto`(1/0)  

**distributed** →
  `storage`(187/7)  
  `error`(66/1)  
  `hooks`(22/0)  
  `auth`(22/0)  
  `protocol`(10/0)  
  `entity`(8/1)  
  `cache`(3/0)  
  `crypto`(2/0)  
  `lock_util`(1/0)  

**engine** →
  `distributed`(95/0)  
  `auth`(45/2)  
  `protocol`(37/5)  
  `error`(33/1)  
  `storage`(32/2)  
  `hooks`(17/0)  
  `config`(16/2)  
  `entity`(12/14)  
  `executor`(9/0)  
  `cache`(4/0)  
  `plugin`(3/0)  
  `datafusion`(3/0)  

**entity** →
  `error`(3/0)  
  `storage`(1/0)  

**error** →
  `storage`(2/0)  

**execution** →
  `storage`(3/0)  

**executor** →
  `storage`(193/20)  
  `error`(92/1)  
  `protocol`(82/15)  
  `auth`(47/3)  
  `entity`(17/5)  
  `distributed`(8/0)  
  `cache`(8/0)  
  `hooks`(6/0)  
  `plugin`(4/0)  
  `monitoring`(3/0)  
  `net_guard`(2/0)  
  `lock_util`(1/0)  
  `execution`(1/0)  
  `engine`(1/3)  

**ffi** →
  `auth`(2/0)  
  `protocol`(1/0)  
  `entity`(1/0)  
  `(根重导出)`(1/0)  

**hooks** →
  `auth`(46/0)  
  `storage`(35/0)  
  `protocol`(9/0)  
  `distributed`(8/0)  
  `error`(4/0)  
  `net_guard`(1/0)  

**lib** →
  `entity`(1/0)  

**lock_util** →
  `error`(2/0)  

**mcp** →
  `datafusion`(114/0)  
  `auth`(68/0)  
  `storage`(30/0)  
  `protocol`(19/63)  
  `entity`(16/81)  
  `config`(10/0)  
  `crypto`(9/0)  
  `engine`(8/12)  
  `hooks`(7/0)  
  `error`(7/0)  
  `net_guard`(5/0)  
  `sql_compat`(3/0)  
  `monitoring`(3/0)  
  `distributed`(3/0)  

**net_guard** →
  `net_guard_core`(2/0)  
  `error`(1/0)  

**pgwire** →
  `engine`(2/0)  
  `auth`(2/0)  
  `sql_compat`(1/0)  
  `datafusion`(1/0)  
  `(根重导出)`(1/0)  

**plugin** →
  `error`(25/0)  
  `net_guard`(17/0)  
  `storage`(12/0)  
  `config`(2/2)  

**protocol** →
  `error`(54/2)  
  `entity`(11/0)  
  `storage`(10/5)  
  `config`(3/0)  
  `crypto`(1/0)  

**root_tests** →

**sql_compat** →
  `entity`(5/0)  
  `protocol`(2/0)  
  `engine`(2/0)  
  `datafusion`(2/0)  
  `error`(1/0)  

**storage** →
  `error`(120/21)  
  `entity`(68/80)  
  `crypto`(63/48)  
  `protocol`(54/53)  
  `lock_util`(22/3)  
  `engine`(7/4)  
  `cache`(7/5)  
  `config`(5/5)  
  `impl_secondary_index_meta_methods`(3/0)  
  `distributed`(3/0)  
  `plugin`(2/2)  
  `datafusion`(2/0)  
  `net_guard`(1/6)  

## ② 生产环清单（A→B 且 B→A 双向生产边；与 Plan34 已知 13 环核对）

```
  环#01  config ↔ storage
  环#02  entity ↔ storage
  环#03  cache ↔ storage
  环#04  datafusion ↔ engine
  环#05  protocol ↔ storage
  环#06  datafusion ↔ storage
  环#07  plugin ↔ storage
  环#08  engine ↔ executor
  环#09  distributed ↔ hooks
  环#10  crypto ↔ storage
  环#11  engine ↔ storage
  环#12  auth ↔ hooks
  环#13  auth ↔ executor
  环#14  distributed ↔ storage
  环#15  auth ↔ engine
  环#16  error ↔ storage
  环#17  datafusion ↔ sql_compat
  环#18  auth ↔ mcp
  合计生产环配对：18
```

已知 13 环机器复算（生产边计数 双向）：
  - error ↔ storage：✓ 双向 (2/120)
  - storage ↔ entity：✓ 双向 (68/1)
  - storage ↔ crypto：✓ 双向 (63/10)
  - storage ↔ protocol：✓ 双向 (54/10)
  - storage ↔ distributed：✓ 双向 (3/187)
  - engine ↔ executor：✓ 双向 (9/1)
  - engine ↔ auth：✓ 双向 (45/15)
  - engine ↔ datafusion：✓ 双向 (3/25)
  - datafusion ↔ sql_compat：✓ 双向 (10/2)
  - hooks ↔ distributed：✓ 双向 (8/22)
  - storage ↔ plugin：✓ 双向 (2/12)
  - storage ↔ config：✓ 双向 (5/8)
  - storage ↔ cache：✓ 双向 (7/2)

## ③ storage 子域矩阵（源=storage/<sub>，格式：`目标`(生产/测试)，生产数降序 top 10）

**storage/approx_query_cache** →
  `protocol`(7/0)  

**storage/auto_embed** →
  `plugin`(1/0)  
  `net_guard`(1/0)  
  `error`(1/0)  

**storage/binary_codec** →
  `error`(1/0)  

**storage/bitcask** →
  `error`(5/0)  
  `entity`(3/0)  

**storage/bitcask_backend** →
  `entity`(35/0)  
  `error`(16/0)  
  `protocol`(3/0)  

**storage/camal_tuner** →
  `config`(4/0)  

**storage/crypto_guard** →
  `crypto`(29/0)  
  `error`(2/0)  

**storage/gpu** →
  `crypto`(10/0)  

**storage/graph_rag** →
  `error`(2/0)  

**storage/graph_store** →
  `error`(1/0)  

**storage/pax_backend** →
  `entity`(17/1)  
  `protocol`(14/0)  
  `error`(8/0)  

**storage/pipeline_core** →
  `error`(11/0)  
  `crypto`(2/0)  

**storage/pks_backend** →
  `error`(57/0)  
  `protocol`(2/0)  
  `entity`(2/0)  

**storage/planner** →
  `protocol`(9/0)  
  `entity`(7/0)  
  `cache`(6/0)  

**storage/saga** →
  `error`(1/0)  

**storage/secondary_index** →
  `impl_secondary_index_meta_methods`(3/0)  

**storage/secure_record** →
  `error`(8/0)  
  `crypto`(5/0)  

**storage/table** →
  `plugin`(1/0)  
  `error`(1/0)  
  `entity`(1/0)  

**storage/tiered_store** →
  `distributed`(3/0)  
  `error`(1/0)  
  `config`(1/0)  

**storage/tokenizer** →
  `lock_util`(8/0)  

**storage/vector** →
  `error`(1/1)  

**storage/(顶层散装)** →
  `protocol`(19/52)  
  `crypto`(17/48)  
  `lock_util`(14/3)  
  `engine`(7/2)  
  `error`(4/20)  
  `entity`(3/79)  
  `datafusion`(2/0)  
  `cache`(1/5)  

## ④ item 级引用（每模块生产 top 12 完整路径）

**auth** →
  `crate::engine::PksDb` ×12  
  `crate::error::PksError::PermissionDenied` ×11  
  `crate::storage::StorageBackend` ×7  
  `crate::error::PksResult` ×7  
  `crate::entity::field::FieldDef` ×7  
  `crate::entity::EntityDef` ×6  
  `crate::auth::principal_context::scope` ×5  
  `crate::error` ×4  
  `crate::entity::field` ×4  
  `crate::crypto::sm3::Sm3Hash::hash` ×4  
  `crate::crypto::rng::fill_random` ×4  
  `crate::storage::pks_backend::CompactValue` ×3  

**cache** →
  `crate::protocol::DsqpResponse` ×4  
  `crate::storage::ttl::TtlManager` ×1  
  `crate::storage::pks_backend::types` ×1  
  `crate::protocol::SortDirection::Desc` ×1  
  `crate::protocol::Pagination` ×1  
  `crate::protocol::OrderBy` ×1  
  `crate::datafusion::router::PksSqlRouter` ×1  
  `crate::datafusion::cache::DataFusionCache` ×1  
  `crate::cache` ×1  
  `crate::auth::rls_mode` ×1  
  `crate::auth` ×1  

**cli** →
  `crate::auth::principal_context::scope_with_auth_sync` ×2  
  `crate::auth::Principal::super_admin` ×2  
  `crate::protocol` ×1  
  `crate::engine` ×1  
  `crate::PksDb` ×1  
  `crate::PKS_DB_VERSION` ×1  

**config** →
  `crate::storage::vector::DistanceMetric` ×3  
  `crate::error` ×3  
  `crate::storage::io_util::pks_atomic_write` ×2  
  `crate::storage::auto_embed::EmbedGlobalConfig` ×2  
  `crate::auth::RlsMode::parse` ×2  
  `crate::storage::binary_codec::pks_codec` ×1  
  `crate::error::PksResult` ×1  
  `crate::error::PksError` ×1  
  `crate::distributed::types::ClusterConfig` ×1  
  `crate::distributed::types` ×1  
  `crate::config::r` ×1  

**crypto** →
  `crate::crypto::big_int::U256` ×25  
  `crate::error` ×14  
  `crate::error::PksError::CryptoError` ×9  
  `crate::error::PksResult` ×6  
  `crate::crypto::field::montgomery` ×5  
  `crate::crypto::ec` ×5  
  `crate::PksResult` ×4  
  `crate::error::PksError` ×3  
  `crate::crypto::safegcd::safegcd_modinv` ×3  
  `crate::crypto::hedged_nonce::generate_hedged_nonce` ×3  
  `crate::crypto::field::Fp` ×3  
  `crate::crypto::ec_ct::ct_select_fp` ×3  

**datafusion** →
  `crate::error::PksResult` ×20  
  `crate::error::PksError::StorageError` ×20  
  `crate::error::PksError::DataFusion` ×17  
  `crate::engine::PksDb` ×17  
  `crate::storage::pks_backend::CompactValue` ×12  
  `crate::entity` ×11  
  `crate::datafusion::mapping_engine::stable_str_key` ×8  
  `crate::auth::has_owner_field` ×7  
  `crate::storage::pks_backend` ×6  
  `crate::engine::PksDb::open_memory` ×6  
  `crate::error::PksError` ×5  
  `crate::auth::current_principal` ×5  

**distributed** →
  `crate::error::PksResult` ×31  
  `crate::storage::pks_backend::Row` ×27  
  `crate::error::PksError::Internal` ×23  
  `crate::storage::wal` ×18  
  `crate::storage::pks_backend::CompactValue` ×17  
  `crate::storage::wal::WalEntry::new` ×15  
  `crate::storage::pks_backend::Transaction` ×14  
  `crate::distributed::replication::ReplicationCoordinator` ×13  
  `crate::storage::pks_backend::StorageBackend` ×12  
  `crate::storage::wal::WalOpType::Insert` ×11  
  `crate::distributed::remote_backend::PassthroughRpc` ×11  
  `crate::storage::wal::GroupCommitWal` ×10  

**engine** →
  `crate::protocol::DsqpResponse` ×14  
  `crate::error::PksError::Internal` ×11  
  `crate::hooks::HookRegistry` ×9  
  `crate::distributed::types::ClusterConfig` ×9  
  `crate::error::PksError::IoError` ×8  
  `crate::distributed::scaler::ClusterScaler` ×7  
  `crate::error::PksResult` ×6  
  `crate::distributed::transport::ReplicationTransport` ×6  
  `crate::distributed::remote_backend::NodeRpcClient` ×6  
  `crate::distributed::cdc::DistributedCdcManager` ×6  
  `crate::storage::pks_backend::StorageBackend` ×5  
  `crate::distributed::stateless_compute::StatelessComputeNode` ×5  

**entity** →
  `crate::entity::entity_def::EntityDef` ×3  
  `crate::storage::binary_codec::pks_codec` ×1  
  `crate::error::PksResult` ×1  
  `crate::error::PksError::FieldNotFound` ×1  
  `crate::error` ×1  
  `crate::entity::relation` ×1  
  `crate::entity::graph::RelationGraph` ×1  
  `crate::entity::field::FieldDef` ×1  
  `crate::entity` ×1  

**error** →
  `crate::storage::bitcask::EngineError::InvalidConfig` ×1  
  `crate::storage::bitcask::EngineError` ×1  

**execution** →
  `crate::storage::pks_backend::Row` ×3  

**executor** →
  `crate::protocol` ×47  
  `crate::error` ×30  
  `crate::error::PksResult` ×23  
  `crate::error::PksError::Internal` ×16  
  `crate::storage::pks_backend::Row` ×14  
  `crate::storage::pks_backend::decimal::rescale_i128` ×11  
  `crate::executor::DsqpExecutor` ×11  
  `crate::error::PksError::ValidationError` ×10  
  `crate::entity::EntityDef` ×8  
  `crate::auth::principal_context::current` ×6  
  `crate::storage::pks_backend::decimal::format_decimal_i128` ×5  
  `crate::storage::columnar_store::ColumnValue` ×5  

**ffi** →
  `crate::protocol` ×1  
  `crate::entity::EntityDef` ×1  
  `crate::auth::principal_context::scope` ×1  
  `crate::auth::Principal` ×1  
  `crate::PksDb` ×1  

**hooks** →
  `crate::storage::wal::WalOpType` ×9  
  `crate::auth::DENY_OR_MISSING` ×9  
  `crate::storage::pks_backend::StorageBackend` ×7  
  `crate::auth::Principal` ×6  
  `crate::protocol::audit_log::AuditLogManager` ×4  
  `crate::auth::principal_context::current` ×4  
  `crate::storage::wal::WalEntry` ×3  
  `crate::hooks::AccessResult::AuthFailed` ×3  
  `crate::distributed::cdc::DistributedCdcManager` ×3  
  `crate::auth::DenyAllAuthorizer` ×3  
  `crate::auth` ×3  
  `crate::storage::wal` ×2  

**lib** →
  `crate::entity::EntityDef` ×1  

**lock_util** →
  `crate::lock_util::lock_or_recover` ×1  
  `crate::lock_util::lock_err` ×1  
  `crate::error::PksError::Internal` ×1  
  `crate::error::PksError` ×1  

**mcp** →
  `crate::mcp::http_helpers::json_response` ×23  
  `crate::mcp::server::McpServer` ×20  
  `crate::datafusion::PksSessionContext::new` ×11  
  `crate::engine::PksDb` ×7  
  `crate::auth::session::SessionStore` ×6  
  `crate::auth::principal_context` ×6  
  `crate::protocol::audit_log::AuditInput` ×5  
  `crate::error::PksResult` ×5  
  `crate::storage::wal::WalOpType::Insert` ×4  
  `crate::protocol` ×4  
  `crate::mcp::http_security::admin_gate` ×4  
  `crate::entity::FieldType` ×4  

**monitoring** →
  `crate::monitoring::histogram::LatencyHistogram` ×1  
  `crate::monitoring::MonitoringConfig` ×1  
  `crate::monitoring` ×1  

**net_guard** →
  `crate::net_guard_core::is_ip_unsafe` ×1  
  `crate::net_guard_core` ×1  
  `crate::error` ×1  

**pgwire** →
  `crate::engine::PksDb` ×2  
  `crate::sql_compat::parser::parse_sql` ×1  
  `crate::pgwire::serve::PgWireConfig::max_rows` ×1  
  `crate::pgwire::handlers::PksPgWireHandlers` ×1  
  `crate::pgwire::encode` ×1  
  `crate::datafusion::PksSessionContext` ×1  
  `crate::auth::principal_context` ×1  
  `crate::auth::Principal` ×1  
  `crate::PKS_DB_VERSION` ×1  

**plugin** →
  `crate::net_guard::validate_safe_url` ×17  
  `crate::error::PksResult` ×11  
  `crate::plugin::registry` ×9  
  `crate::plugin::embedding::EmbeddingPluginConfig` ×6  
  `crate::plugin::embedding` ×6  
  `crate::plugin::registry::Plugin` ×5  
  `crate::error::PksError::StorageError` ×5  
  `crate::storage::pks_backend::StorageBackend` ×4  
  `crate::plugin::embedding_impl::response_parse::parse_tongyi` ×4  
  `crate::plugin::embedding_impl::response_parse::parse_data_embedding` ×4  
  `crate::error::PksError::NotImplemented` ×4  
  `crate::error::PksError::DatabaseError` ×4  

**protocol** →
  `crate::error::PksError::ValidationError` ×28  
  `crate::error::PksResult` ×10  
  `crate::error::PksError::Internal` ×4  
  `crate::storage::pipeline::PipelineStep` ×3  
  `crate::error::PksError::PermissionDenied` ×3  
  `crate::error::PksError::CapacityExceeded` ×3  
  `crate::entity::RelationGraph` ×3  
  `crate::entity::EntityDef` ×3  
  `crate::storage::saga::SagaStep` ×2  
  `crate::protocol::system_tables` ×2  
  `crate::protocol::response_error_code::DsqpErrorCode::Unknown` ×2  
  `crate::protocol::DsqpResponse` ×2  

**sql_compat** →
  `crate::entity::field::FieldType` ×4  
  `crate::engine::PksDb` ×2  
  `crate::sql_compat::translator::sql_data_type_to_field_type` ×1  
  `crate::sql_compat::translator::extract_expr_value` ×1  
  `crate::sql_compat::parser::extract_table_from_body` ×1  
  `crate::sql_compat::SqlCompatPlugin::new` ×1  
  `crate::sql_compat` ×1  
  `crate::protocol::DsqpRequest` ×1  
  `crate::protocol` ×1  
  `crate::error::PksError::TableNotFound` ×1  
  `crate::entity` ×1  
  `crate::datafusion::PksSqlRouter::with_context` ×1  

**storage** →
  `crate::error::PksResult` ×80  
  `crate::storage::pks_backend` ×25  
  `crate::storage::pks_backend::StorageBackend` ×24  
  `crate::entity::FieldType` ×22  
  `crate::error` ×20  
  `crate::entity::EntityDef` ×20  
  `crate::storage::columnar_store::ColumnValue` ×19  
  `crate::protocol` ×19  
  `crate::lock_util::write_or_recover` ×15  
  `crate::storage::pks_backend::ColumnarChunk` ×14  
  `crate::storage::bitcask_backend::open::BitcaskBackend` ×14  
  `crate::storage::vector::hnsw_ops::BitSet` ×13  

## ⑤ pub(crate) 分模块计数（生产/测试）——拆 crate 后需升 pub 的机械改动面

| 模块 | 生产 | 测试 |
|:---|---:|---:|
| `storage/vector` | 281 | 5 |
| `executor` | 127 | 1 |
| `storage/bitcask` | 113 | 0 |
| `storage/gpu` | 94 | 0 |
| `storage/bitcask_backend` | 78 | 0 |
| `crypto` | 73 | 1 |
| `storage/pax_backend` | 40 | 2 |
| `storage/graph_store` | 24 | 0 |
| `storage/graph_rag` | 23 | 1 |
| `storage/diskann` | 22 | 0 |
| `storage/tiered_store` | 21 | 2 |
| `storage/(top)` | 17 | 15 |
| `engine` | 16 | 0 |
| `storage/bm25` | 15 | 0 |
| `storage/alt_index` | 11 | 0 |
| `storage/rtree` | 11 | 0 |
| `storage/kg_reasoner` | 10 | 2 |
| `storage/planner` | 9 | 0 |
| `mcp` | 8 | 1 |
| `storage/learned_index_pla` | 7 | 0 |
| `ffi` | 4 | 0 |
| `pgwire` | 4 | 0 |
| `protocol` | 3 | 0 |
| `storage/binary_codec` | 3 | 0 |
| `storage/gc_worker` | 3 | 0 |
| `storage/wal` | 3 | 0 |
| `datafusion` | 2 | 0 |
| `distributed` | 2 | 2 |
| `storage/columnar_store` | 2 | 0 |
| `hooks` | 1 | 0 |
| `storage/pks_backend` | 1 | 0 |
| `storage/quotient_filter` | 1 | 0 |
| `storage/secondary_index` | 1 | 0 |
| `storage/secure_record` | 1 | 0 |
| `storage/storage_strategy` | 1 | 0 |

生产 pub(crate) 合计：**1032 处**

## ⑥ 悬案裁定数据

### 6.1 columnar_store（疑 executor 域内存格式）
外部引用者（生产，按模块汇总）：
     51   storage
      8   executor
      3   datafusion
      2   plugin
测试引用数：22
columnar_store 自身出边（→谁）：

### 6.2 planner（疑 executor 域）
外部引用者（生产，按模块汇总）：
      3   executor
planner 自身出边（→谁）：
  `protocol`(9)  
  `entity`(7)  
  `cache`(6)  

### 6.3 storage 顶层散装生产文件（逐文件：行数 + 跨域引用）
| 文件 | 行数 | 引用 executor/engine/protocol/datafusion/mcp/hooks |
|:---|---:|:---|
| `adaptive_cache.rs` | 227 | - |
| `aeris_filter.rs` | 258 | - |
| `agent_memory.rs` | 115 | - |
| `bitcask_debug_test.rs` | 32 | - |
| `bitcask_memory_test.rs` | 26 | - |
| `bloom.rs` | 353 | - |
| `column_chunk_secure.rs` | 123 | - |
| `compact.rs` | 94 | - |
| `core.rs` | 43 | - |
| `cov_r10_error.rs` | 256 | 1 crate::protocol  |
| `cov_r7_entity.rs` | 274 | - |
| `cov_r8_storage.rs` | 176 | - |
| `cov_r9_cache.rs` | 154 | - |
| `crdt.rs` | 328 | - |
| `crdt_merge.rs` | 143 | - |
| `crypto_field_bug_hunt.rs` | 585 | - |
| `crypto_sm2_solinas_diagnostic.rs` | 114 | - |
| `debug_actuate_errors.rs` | 74 | 1 crate::protocol  |
| `debug_filter.rs` | 31 | 1 crate::protocol  |
| `debug_graph_weight.rs` | 50 | 1 crate::protocol  |
| `debug_nan_fix.rs` | 27 | 1 crate::protocol  |
| `golden_test.rs` | 502 | 1 crate::protocol  |
| `gpu_diag.rs` | 191 | - |
| `h1_debug_test.rs` | 73 | - |
| `hnsw_persist.rs` | 350 | - |
| `io_util.rs` | 188 | - |
| `learned_index.rs` | 178 | - |
| `materialized_view.rs` | 266 | - |
| `materialized_view_helpers.rs` | 310 | 2 crate::protocol  |
| `mod.rs` | 1322 | - |
| `observe.rs` | 186 | - |
| `observer.rs` | 251 | 2 crate::protocol  |
| `pattern_cache_unit_test.rs` | 234 | 2 crate::datafusion  |
| `pax_double_buffer.rs` | 175 | - |
| `pax_parallel.rs` | 91 | - |
| `persistence.rs` | 119 | - |
| `pipeline.rs` | 162 | - |
| `pipeline_condition.rs` | 275 | - |
| `quotient_filter.rs` | 411 | - |
| `round16_debug_null_deser.rs` | 48 | - |
| `round16_pipeline_condition_debug.rs` | 43 | - |
| `round16_pipeline_condition_edge_cases.rs` | 204 | - |
| `round25_error_paths_and_edge_cases.rs` | 362 | 1 crate::engine 1 crate::protocol  |
| `round26_memory_and_watch_operations.rs` | 297 | 1 crate::engine 1 crate::protocol  |
| `round27_filter_and_sort_operations.rs` | 344 | 1 crate::engine 1 crate::protocol  |
| `round28_storage_backend_edge_cases.rs` | 340 | 1 crate::engine 1 crate::protocol  |
| `round29_update_and_delete_operations.rs` | 286 | 1 crate::engine 1 crate::protocol  |
| `round30_comprehensive_final_round.rs` | 338 | 1 crate::engine 1 crate::protocol  |
| `round39_deep_bug_hunt.rs` | 711 | 1 crate::protocol  |
| `round40_aggressive_bug_hunt.rs` | 884 | 1 crate::protocol  |
| `round46_cli_aggressive_bug_hunt.rs` | 378 | 1 crate::engine  |
| `sandbox.rs` | 149 | - |
| `simple_actuate_debug.rs` | 87 | 1 crate::protocol  |
| `sm2_gpu_mod_test.rs` | 248 | - |
| `sm2_gpu_step_test.rs` | 206 | - |
| `snapshot.rs` | 10 | - |
| `test_helpers.rs` | 20 | - |
| `text_dedup.rs` | 323 | - |
| `ttl.rs` | 167 | - |
| `value_compress.rs` | 124 | - |
| `zone_map.rs` | 113 | - |
| `zset_view.rs` | 261 | - |

### 6.4 duckdb 使用点（src 内，生产）
src/mcp/admin/export.rs:349:/// （duckdb / spark / pandas / pyarrow）读取的文件。

### 6.5 crypto_guard 归属
外部引用者（生产，按模块；storage/crypto_guard 自身除外）：
      8   executor
      4   crypto
      3   mcp
      2   storage

### 6.6 agent_memory 同名双处
- src/storage/agent_memory.rs 头部：
    //! Agent Memory — AI Agent 记忆管理
    //!
    //! 短期记忆：会话级，TTL 自动过期（复用 storage::ttl）
    //! 长期记忆：持久化，自动 BM25 + Vector 索引
    //! 重要性评分：基于访问频率和衰减因子
    //!
    //! 论文支撑：
    //!   - MemGPT (Packer et al., ICLR 2024) — LLM 记忆管理
- src/executor/agent_memory.rs 头部：
    //! Agent Memory 模块 - 负责处理 AI Agent 记忆相关操作
    //!
    //! 职责：
    //! 1. Observe：注册观察者
    //! 2. Subscribe：Pull 模式事件拉取（push/stop 分支已拆分到 agent_memory_helpers）
    //! 3. Remember：短期/长期记忆存储
    //! 4. Recall：基于 BM25 的记忆检索
    
- 引用 crate::storage::agent_memory（生产）：
src/executor/agent_memory.rs:12:use crate::storage::agent_memory;
- 引用 crate::executor::agent_memory（生产）：
  （无）

## ⑦ 伪装测试文件挂载核查

| 文件 | 行数 | mod 挂载处 | 判定 |
|:---|---:|:---|:---|
| `src/cache/pattern_cache_unit_test.rs` | 234 | - | **未挂载（死代码嫌疑）** |
| `src/storage/bitcask/bitcask_debug_test.rs` | 35 | Cargo.toml 显式目标 | [[bin]] 注册 ✓ |
| `src/storage/bitcask/bitcask_memory_test.rs` | 34 | - | **未挂载（死代码嫌疑）** |
| `src/storage/bitcask_debug_test.rs` | 32 | Cargo.toml 显式目标 | [[bin]] 注册 ✓ |
| `src/storage/bitcask_memory_test.rs` | 26 | - | **未挂载（死代码嫌疑）** |
| `src/storage/debug_actuate_errors.rs` | 74 | Cargo.toml 显式目标 | [[bin]] 注册 ✓ |
| `src/storage/debug_filter.rs` | 31 | Cargo.toml 显式目标 | [[bin]] 注册 ✓ |
| `src/storage/debug_graph_weight.rs` | 50 | Cargo.toml 显式目标 | [[bin]] 注册 ✓ |
| `src/storage/debug_nan_fix.rs` | 27 | Cargo.toml 显式目标 | [[bin]] 注册 ✓ |
| `src/storage/golden_test.rs` | 502 | - | **未挂载（死代码嫌疑）** |
| `src/storage/h1_debug_test.rs` | 73 | Cargo.toml 显式目标 | [[bin]] 注册 ✓ |
| `src/storage/pattern_cache_unit_test.rs` | 234 | - | **未挂载（死代码嫌疑）** |
| `src/storage/sm2_gpu_mod_test.rs` | 248 | - | **未挂载（死代码嫌疑）** |
| `src/storage/sm2_gpu_step_test.rs` | 206 | - | **未挂载（死代码嫌疑）** |
| `src/storage/test_helpers.rs` | 20 | src/storage/mod.rs:29 | cfg(test) ✓ |

## ⑧ rename map 初稿（round*/bughunt* → 建议名 → 目标 crate；S3/S6 按引用复核后定稿）

| 现路径 | 建议新名 | 目标 crate |
|:---|:---|:---|
| `src/cli/round18_cli_boundary_tests.rs` | `cli_tests.rs` | facade |
| `src/cli/round22_ffi_and_cli_boundary_tests.rs` | `ffi_and_cli_tests.rs` | facade |
| `src/cli/round30_cli_boundary_tests.rs` | `cli_tests.rs` | facade |
| `src/cli/round46_cli_aggressive_bug_hunt.rs` | `cli_aggressive_bug_hunt.rs` | facade |
| `src/config/round26_config_boundary_tests.rs` | `config_tests.rs` | config |
| `src/crypto/round23_crypto_boundary_tests.rs` | `crypto_tests.rs` | crypto |
| `src/crypto/round48_crypto_guard_boundary_tests.rs` | `crypto_guard_tests.rs` | crypto |
| `src/engine/round16_ffx_engine_boundary_tests.rs` | `ffx_engine_tests.rs` | pks-engine |
| `src/engine/round34_engine_boundary_tests.rs` | `engine_tests.rs` | pks-engine |
| `src/executor/round79_saga_executor_boundary_tests.rs` | `saga_executor_tests.rs` | pks-executor |
| `src/mcp/round05_http_security_tests.rs` | `http_security_tests.rs` | pks-mcp |
| `src/protocol/round05_filter_injection_tests.rs` | `filter_injection_tests.rs` | pks-protocol |
| `src/protocol/round31_protocol_validation_boundary_tests.rs` | `protocol_validation_tests.rs` | pks-protocol |
| `src/protocol/round33_protocol_boundary_tests.rs` | `protocol_tests.rs` | pks-protocol |
| `src/protocol/round40_security_hunt_hardening_tests.rs` | `security_hunt_hardening_tests.rs` | pks-protocol |
| `src/storage/bitcask/round19_bitcask_boundary_tests.rs` | `bitcask_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/bitcask/round1_bitcask_insert_tests.rs` | `bitcask_insert_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/bitcask/round2_bitcask_boundary_tests.rs` | `bitcask_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/bitcask/round35_bitcask_engine_boundary_tests.rs` | `bitcask_engine_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/graph_rag/round49_graph_rag_boundary_tests.rs` | `graph_rag_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/learned_index_pla/round51_learned_index_boundary_tests.rs` | `learned_index_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/learned_index_pla/round65_learned_index_pla_boundary_tests.rs` | `learned_index_pla_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round16_debug_null_deser.rs` | `debug_null_deser.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round16_mutation_bloom_tests.rs` | `mutation_bloom_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round16_mutation_condition_tests.rs` | `mutation_condition_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round16_mutation_hash_tests.rs` | `mutation_hash_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round16_mutation_zset_tests.rs` | `mutation_zset_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round16_pipeline_condition_bug_tests.rs` | `pipeline_condition_bug_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round16_pipeline_condition_debug.rs` | `pipeline_condition_debug.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round16_pipeline_condition_edge_cases.rs` | `pipeline_condition_edge_cases.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round1_sm3_tests.rs` | `sm3_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round21_coverage_comprehensive_tests.rs` | `coverage_comprehensive_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round21_field_index_boundary_tests.rs` | `field_index_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round22_auto_embed_boundary_tests.rs` | `auto_embed_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round22_storage_get_boundary_tests.rs` | `storage_get_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round22_wal_boundary_tests.rs` | `wal_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round23_filter_boundary_tests.rs` | `filter_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round23_graph_and_aggregate_tests.rs` | `graph_and_aggregate_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round23_storage_insert_boundary_tests.rs` | `storage_insert_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round24_graph_boundary_tests.rs` | `graph_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round24_storage_update_boundary_tests.rs` | `storage_update_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round25_bloom_boundary_tests.rs` | `bloom_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round25_error_paths_and_edge_cases.rs` | `error_paths_and_edge_cases.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round25_sm2_boundary_tests.rs` | `sm2_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round26_memory_and_watch_operations.rs` | `memory_and_watch_operations.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round26_rbac_privilege_leak_tests.rs` | `rbac_privilege_leak_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round26_text_search_boundary_tests.rs` | `text_search_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round27_batch_operations_boundary_tests.rs` | `batch_operations_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round27_filter_and_sort_operations.rs` | `filter_and_sort_operations.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round27_pax_block_dirty_tests.rs` | `pax_block_dirty_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round27_sm9_boundary_tests.rs` | `sm9_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round27_tokenizer_boundary_tests.rs` | `tokenizer_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round28_storage_backend_edge_cases.rs` | `storage_backend_edge_cases.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round28_wal_boundary_tests.rs` | `wal_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round29_dedup_boundary_tests.rs` | `dedup_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round29_error_handling_boundary_tests.rs` | `error_handling_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round29_update_and_delete_operations.rs` | `update_and_delete_operations.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round2_sm3_boundary_tests.rs` | `sm3_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round30_comprehensive_final_round.rs` | `comprehensive_final_round.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round30_transaction_boundary_tests.rs` | `transaction_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round31_materialized_view_boundary_tests.rs` | `materialized_view_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round31_saga_boundary_tests.rs` | `saga_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round31_saga_simple_tests.rs` | `saga_simple_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round32_schema_boundary_tests.rs` | `schema_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round32_serialization_boundary_tests.rs` | `serialization_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round33_saga_operations_boundary_tests.rs` | `saga_operations_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round34_dsqp_operation_boundary_tests.rs` | `dsqp_operation_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round36_bloom_filter_boundary_tests.rs` | `bloom_filter_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round37_error_boundary_tests.rs` | `error_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round37_hash_index_boundary_tests.rs` | `hash_index_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round38_bug_hunt_boundary_tests.rs` | `bug_hunt_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round38_direct_index_boundary_tests.rs` | `direct_index_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round39_deep_bug_hunt.rs` | `deep_bug_hunt.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round39_namespace_boundary_tests.rs` | `namespace_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round40_aggressive_bug_hunt.rs` | `aggressive_bug_hunt.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round40_pax_backend_boundary_tests.rs` | `pax_backend_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round41_wal_boundary_tests.rs` | `wal_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round42_columnar_boundary_tests.rs` | `columnar_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round43_filter_optimizer_boundary_tests.rs` | `filter_optimizer_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round44_secondary_index_boundary_tests.rs` | `secondary_index_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round45_query_planner_boundary_tests.rs` | `query_planner_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round46_cli_aggressive_bug_hunt.rs` | `cli_aggressive_bug_hunt.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round46_gc_worker_boundary_tests.rs` | `gc_worker_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round47_tiered_store_boundary_tests.rs` | `tiered_store_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round50_diskann_boundary_tests.rs` | `diskann_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round52_auto_embed_boundary_tests.rs` | `auto_embed_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round53_approx_query_boundary_tests.rs` | `approx_query_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round54_crdt_boundary_tests.rs` | `crdt_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round55_observe_boundary_tests.rs` | `observe_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round56_bm25_boundary_tests.rs` | `bm25_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round57_field_index_boundary_tests.rs` | `field_index_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round58_vlog_boundary_tests.rs` | `vlog_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round59_zone_map_boundary_tests.rs` | `zone_map_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round60_quotient_filter_boundary_tests.rs` | `quotient_filter_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round61_secondary_index_types_boundary_tests.rs` | `secondary_index_types_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round62_storage_strategy_boundary_tests.rs` | `storage_strategy_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round63_net_guard_boundary_tests.rs` | `net_guard_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round66_pax_incremental_boundary_tests.rs` | `pax_incremental_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round67_pax_compress_boundary_tests.rs` | `pax_compress_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round68_pax_double_buffer_boundary_tests.rs` | `pax_double_buffer_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round69_pax_parallel_boundary_tests.rs` | `pax_parallel_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round70_binary_codec_boundary_tests.rs` | `binary_codec_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round71_region_manager_boundary_tests.rs` | `region_manager_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round72_field_index_manager_boundary_tests.rs` | `field_index_manager_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round73_vlog_manager_boundary_tests.rs` | `vlog_manager_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round74_journal_boundary_tests.rs` | `journal_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round75_checkpoint_boundary_tests.rs` | `checkpoint_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round76_wal_reader_boundary_tests.rs` | `wal_reader_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round77_recovery_boundary_tests.rs` | `recovery_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round78_group_commit_boundary_tests.rs` | `group_commit_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round80_change_observer_boundary_tests.rs` | `change_observer_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round81_bitmap_boundary_tests.rs` | `bitmap_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round82_binary_codec_invariant_tests.rs` | `binary_codec_invariant_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round84_zone_map_invariant_tests.rs` | `zone_map_invariant_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round85_bloom_filter_no_false_negative_tests.rs` | `bloom_filter_no_false_negative_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/round8_p2_security_tests.rs` | `p2_security_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/vector/round24_dedup_vector_diskann_tests.rs` | `dedup_vector_diskann_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/vector/round25_vector_search_boundary_tests.rs` | `vector_search_tests.rs` | pks-storage 域（子域按引用复核） |
| `src/storage/vector/round5_vector_tests.rs` | `vector_tests.rs` | pks-storage 域（子域按引用复核） |
| `tests/audit_archive/bughunt02_learned_index_zone_tests.rs` | `learned_index_zone_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt02_zone_map_learned_index_tests.rs` | `zone_map_learned_index_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt10_turbo_quant_id_compression_tests.rs` | `turbo_quant_id_compression_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt10_validate_boundary_tests.rs` | `validate_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt11_hybrid_optimizer_camal_tests.rs` | `hybrid_optimizer_camal_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt12_litune_quake_tests.rs` | `litune_quake_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt13_distance_sq_gptuner_tests.rs` | `distance_sq_gptuner_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt15_pax_columnar_graphstream_tests.rs` | `pax_columnar_graphstream_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt16_bm25_tokenizer_approx_tests.rs` | `bm25_tokenizer_approx_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt17_pla_filter_tests.rs` | `pla_filter_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt18_materialized_view_aggregate_tests.proptest-regressions` | `materialized_view_aggregate_tests.proptest-regressions` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt18_materialized_view_aggregate_tests.rs` | `materialized_view_aggregate_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt19_pax_table_boundary_tests.rs` | `pax_table_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt19_pax_write_boundary_tests.rs` | `pax_write_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt19_sq_bitpack_codec_tests.rs` | `sq_bitpack_codec_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt19_state_boundary_tests.rs` | `state_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt19_transaction_boundary_tests.rs` | `transaction_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt20_delete_boundary_tests.rs` | `delete_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt20_insert_boundary_tests.rs` | `insert_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt20_integrity_types_boundary_tests.rs` | `integrity_types_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt20_ivfpq_crackivf_altindex_tests.rs` | `ivfpq_crackivf_altindex_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt20_select_boundary_tests.rs` | `select_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_admin_boundary_tests.rs` | `admin_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_backup_ops_boundary_tests.rs` | `backup_ops_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_call_boundary_tests.rs` | `call_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_fusion_transql_boundary_tests.rs` | `fusion_transql_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_graph_rag_boundary_tests.rs` | `graph_rag_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_transaction_boundary_tests.rs` | `transaction_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_turboquant_hybrid_compact_tests.rs.disabled` | `turboquant_hybrid_compact_tests.rs.disabled` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_update_boundary_tests.rs` | `update_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt21_vector_search_boundary_tests.rs` | `vector_search_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_batch_evaluate_filter_skip.rs` | `bughunt_batch_evaluate_filter_skip.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_delete_hash_collision_tests.rs` | `bughunt_delete_hash_collision_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_entity_persist_path_traversal_tests.rs.disabled` | `bughunt_entity_persist_path_traversal_tests.rs.disabled` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_net_guard_ipv6_uflow.rs` | `bughunt_net_guard_ipv6_uflow.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_r3_boundary_tests.rs` | `bughunt_r3_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_r4_boundary_tests.rs` | `bughunt_r4_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_r8_boundary_tests.rs` | `bughunt_r8_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_r9_boundary_tests.rs` | `bughunt_r9_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/bughunt_round2_boundary_tests.rs` | `bughunt_round2_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round16_bug_discovery_report.md` | `bug_discovery_report.md` | facade tests/ 或随域 |
| `tests/audit_archive/round16_debug_nan.rs` | `debug_nan.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round16_debug_null_deser.rs` | `debug_null_deser.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round16_debug_null_equals.rs` | `debug_null_equals.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round16_pipeline_condition_debug.rs` | `pipeline_condition_debug.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round25_boundary_bug_verification_tests.rs` | `boundary_bug_verification_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round31_bug_hunting_deep_tests.rs` | `bug_hunting_deep_tests.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round39_deep_bug_hunt.rs` | `deep_bug_hunt.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round40_aggressive_bug_hunt.rs` | `aggressive_bug_hunt.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round43_aggressive_bug_hunt.rs` | `aggressive_bug_hunt.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round44_deep_bug_hunt.rs` | `deep_bug_hunt.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round45_mcp_aggressive_bug_hunt.rs` | `mcp_aggressive_bug_hunt.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round46_cli_aggressive_bug_hunt.rs` | `cli_aggressive_bug_hunt.rs` | facade tests/ 或随域 |
| `tests/audit_archive/round47_storage_aggressive_bug_hunt.rs` | `storage_aggressive_bug_hunt.rs` | facade tests/ 或随域 |
| `tests/bughunt` | `bughunt` | facade tests/ 或随域 |
| `tests/round10_p4_utility_tests.rs` | `p4_utility_tests.rs` | facade tests/ 或随域 |
| `tests/round16_bitcask_boundary_tests.rs` | `bitcask_tests.rs` | facade tests/ 或随域 |
| `tests/round16_ffx_engine_boundary_tests.proptest-regressions` | `ffx_engine_tests.proptest-regressions` | facade tests/ 或随域 |
| `tests/round16_mutation_graph_tests.rs` | `mutation_graph_tests.rs` | facade tests/ 或随域 |
| `tests/round16_mutation_pipeline_tests.rs` | `mutation_pipeline_tests.rs` | facade tests/ 或随域 |
| `tests/round16_mutation_saga_tests.rs` | `mutation_saga_tests.rs` | facade tests/ 或随域 |
| `tests/round16_mutation_test_report.md` | `mutation_test_report.md` | facade tests/ 或随域 |
| `tests/round16_pipeline_boundary_supplement_tests.rs` | `pipeline_supplement_tests.rs` | facade tests/ 或随域 |
| `tests/round16_pipeline_boundary_tests.proptest-regressions` | `pipeline_tests.proptest-regressions` | facade tests/ 或随域 |
| `tests/round16_pipeline_boundary_tests.rs` | `pipeline_tests.rs` | facade tests/ 或随域 |
| `tests/round16_pipeline_condition_edge_cases.rs` | `pipeline_condition_edge_cases.rs` | facade tests/ 或随域 |
| `tests/round16_pipeline_testing_achievement.md` | `pipeline_testing_achievement.md` | facade tests/ 或随域 |
| `tests/round17_mcp_server_comprehensive_boundary_tests.proptest-regressions` | `mcp_server_comprehensive_tests.proptest-regressions` | facade tests/ 或随域 |
| `tests/round17_mcp_server_comprehensive_boundary_tests.rs` | `mcp_server_comprehensive_tests.rs` | facade tests/ 或随域 |
| `tests/round18_mcp_boundary_exception_tests.rs` | `mcp_exception_tests.rs` | facade tests/ 或随域 |
| `tests/round18_mcp_comprehensive_tests.rs` | `mcp_comprehensive_tests.rs` | facade tests/ 或随域 |
| `tests/round18_pipeline_boundary_tests.rs` | `pipeline_tests.rs` | facade tests/ 或随域 |
| `tests/round18_tiered_store_boundary_tests.rs` | `tiered_store_tests.rs` | facade tests/ 或随域 |
| `tests/round1_executor_insert_tests.rs` | `executor_insert_tests.rs` | facade tests/ 或随域 |
| `tests/round20_executor_boundary_tests.rs` | `executor_tests.rs` | facade tests/ 或随域 |
| `tests/round24_cache_boundary_tests.rs` | `cache_tests.rs` | facade tests/ 或随域 |
| `tests/round25_error_paths_and_edge_cases.rs` | `error_paths_and_edge_cases.rs` | facade tests/ 或随域 |
| `tests/round26_memory_and_watch_operations.rs` | `memory_and_watch_operations.rs` | facade tests/ 或随域 |
| `tests/round27_filter_and_sort_operations.rs` | `filter_and_sort_operations.rs` | facade tests/ 或随域 |
| `tests/round28_storage_backend_edge_cases.rs` | `storage_backend_edge_cases.rs` | facade tests/ 或随域 |
| `tests/round29_update_and_delete_operations.rs` | `update_and_delete_operations.rs` | facade tests/ 或随域 |
| `tests/round30_cache_boundary_tests.rs` | `cache_tests.rs` | facade tests/ 或随域 |
| `tests/round30_comprehensive_final_round.rs` | `comprehensive_final_round.rs` | facade tests/ 或随域 |
| `tests/round32_mutation_attack_tests.rs` | `mutation_attack_tests.rs` | facade tests/ 或随域 |
| `tests/round3_filter_tests.rs` | `filter_tests.rs` | facade tests/ 或随域 |
| `tests/round41_engine_coverage_v2.rs` | `engine_coverage_v2.rs` | facade tests/ 或随域 |
| `tests/round41_engine_tests.rs` | `engine_tests.rs` | facade tests/ 或随域 |
| `tests/round42_executor_coverage_v2.rs` | `executor_coverage_v2.rs` | facade tests/ 或随域 |
| `tests/round42_executor_tests.rs` | `executor_tests.rs` | facade tests/ 或随域 |
| `tests/round4_protocol_tests.rs` | `protocol_tests.rs` | facade tests/ 或随域 |
| `tests/round4_security_tests.rs` | `security_tests.rs` | facade tests/ 或随域 |
| `tests/round4_update_tests.rs` | `update_tests.rs` | facade tests/ 或随域 |
| `tests/round5_concurrent_tests.rs` | `concurrent_tests.rs` | facade tests/ 或随域 |
| `tests/round5_integration_tests.rs` | `integration_tests.rs` | facade tests/ 或随域 |
| `tests/round6_p0_core_tests.rs` | `p0_core_tests.rs` | facade tests/ 或随域 |
| `tests/round83_filter_optimizer_consistency_tests.rs` | `filter_optimizer_consistency_tests.rs` | facade tests/ 或随域 |
| `tests/round85_bloom_filter_no_false_negative_tests.rs.back` | `bloom_filter_no_false_negative_tests.rs.back` | facade tests/ 或随域 |

合计待改名：216 个文件

---
报告完。复跑：`bash scripts/dep_map.sh`。
