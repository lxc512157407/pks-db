# 超长文件拆分登记册（终版 · 2026-09-26）

> **口径**：铁律 15——核心逻辑 ≥400 行（CI advisory ≤1000，400 为提交前预警线）。
> 核心行数 = 剔除 `#[cfg(test)]` 后行数。测试文件不受限。
>
> **✅ 已拆**：53 个文件（五批），14 crate 编译零错误，全量测试回归绿。
> **🚫 WIP**：0 个（同事活跃改动）
> **⏭️ 豁免**：3 个（trait 单块/已回滚待专项）
> **⏳ 待拆**：39 个
>
> 豁免文件：trait impl 不可拆多块（语言限制），需专项抽壳重构

## ⏳ 待拆（39 个）

| 核心行 | 总行 | 文件 |
|---:|---:|:---|
| 860 | 860 | `crates/pks-datafusion/src/router/route.rs` |
| 540 | 540 | `crates/pks-mcp/src/http/server.rs` |
| 455 | 574 | `crates/pks-executor/src/pipeline/pipeline_serial.rs` |
| 454 | 454 | `crates/pks-vector/src/storage/vector/self_learning/core.rs` |
| 454 | 454 | `crates/pks-datafusion/src/read_csv_table_fn/mod.rs` |
| 453 | 453 | `crates/pks-sql-compat/src/parser/rewrite_mysql.rs` |
| 447 | 447 | `crates/pks-distributed/src/runtime/builder.rs` |
| 446 | 582 | `crates/pks-storage/src/columnar_store/block/encoding_select.rs` |
| 445 | 445 | `crates/pks-executor/src/columnar_ops/columnar_write.rs` |
| 443 | 588 | `crates/pks-executor/src/intent_gate/gate.rs` |
| 442 | 442 | `src/bin/bench_gpu_vector.rs` |
| 440 | 503 | `crates/pks-mcp/src/admin/roles.rs` |
| 437 | 542 | `crates/pks-distributed/src/scaler.rs` |
| 434 | 564 | `crates/pks-auth/src/session/mod.rs` |
| 434 | 553 | `crates/pks-vector/src/storage/quotient_filter.rs` |
| 433 | 598 | `crates/pks-resp/src/handlers.rs` |
| 432 | 432 | `src/main.rs` |
| 432 | 432 | `crates/pks-storage/src/pax_backend/utils/pax_stream/idx.rs` |
| 429 | 529 | `crates/pks-common/src/protocol_types/request.rs` |
| 429 | 429 | `crates/pks-storage/src/pax_backend/utils/pax_io_v5/header.rs` |
| 427 | 480 | `crates/pks-mcp/src/admin/cluster.rs` |
| 427 | 427 | `crates/pks-storage/src/pax_backend/utils/pax_io_column/v5.rs` |
| 426 | 426 | `crates/pks-datafusion/src/read_csv_table_fn/lex.rs` |
| 425 | 663 | `crates/pks-crypto/src/crypto/sm9/sign.rs` |
| 422 | 535 | `crates/pks-bitcask/src/bitcask/engine/scan.rs` |
| 422 | 422 | `crates/pks-executor/src/columnar_ops/pax_query/exec.rs` |
| 421 | 421 | `crates/pks-bitcask/src/bitcask/engine/mod.rs` |
| 419 | 419 | `crates/pks-crypto/src/crypto/sm2/key/keypair.rs` |
| 418 | 579 | `crates/pks-config/src/lib.rs` |
| 416 | 416 | `crates/pks-sql-compat/src/parser/rewrite_partition.rs` |
| 414 | 414 | `crates/pks-bitcask/src/storage_strategy/profile.rs` |
| 412 | 469 | `crates/pks-mcp/src/admin/crypto.rs` |
| 409 | 409 | `crates/pks-storage/src/pax_backend/pax_lazy_stream/stream.rs` |
| 408 | 499 | `crates/pks-graph/src/storage/auto_embed/presets.rs` |
| 408 | 408 | `crates/pks-sql-compat/src/parser/rewrite_files/from_file.rs` |
| 405 | 405 | `crates/pks-sql-compat/src/date_functions/mysql_family.rs` |
| 402 | 402 | `crates/pks-engine/src/engine_config/apply_diff.rs` |
| 402 | 402 | `crates/pks-common/src/backend_utils/utils/filter/mod.rs` |
| 401 | 401 | `crates/pks-common/src/protocol_types/response/response_impl.rs` |

## 🚫 同事 WIP（0 个，等提交后第五+批处理）

| 核心行 | 总行 | 文件 |
|---:|---:|:---|

## ⏭️ 豁免（3 个）

| 核心行 | 原因 | 文件 |
|---:|:---|:---|
| 1019 | 1019 | `crates/pks-storage/src/pax_backend/utils/pax_io_v5/decode.rs` |
| 735 | 735 | `crates/pks-datafusion/src/read_csv_table_fn/pipeline.rs` |
| 718 | 1060 | `crates/pks-common/src/storage_backend/storage_trait.rs` |
