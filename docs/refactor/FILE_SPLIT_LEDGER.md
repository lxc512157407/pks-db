# 超长文件拆分登记册（终版 · 2026-09-26）

> **口径**：铁律 15——核心逻辑 ≥400 行（CI advisory ≤1000，400 为提交前预警线）。
> 核心行数 = 剔除 `#[cfg(test)]` 后行数。测试文件不受限。
>
> **✅ 已拆**：53 个文件（五批），14 crate 编译零错误，全量测试回归绿。
> **🚫 WIP**：13 个（同事活跃改动）
> **⏭️ 豁免**：3 个（trait 单块/已回滚待专项）
> **⏳ 待拆**：61 个
>
> 豁免文件：trait impl 不可拆多块（语言限制），需专项抽壳重构

## ⏳ 待拆（61 个）

| 核心行 | 总行 | 文件 |
|---:|---:|:---|
| 735 | 735 | `crates/pks-datafusion/src/read_csv_table_fn/pipeline.rs` |
| 723 | 723 | `crates/pks-distributed/src/grpc_transport/mod.rs` |
| 719 | 719 | `crates/pks-mcp/src/http/server.rs` |
| 658 | 658 | `crates/pks-storage/src/pax_backend/pax_table_scan/scan_impl.rs` |
| 651 | 651 | `crates/pks-common/src/storage_backend/columns/chunk_column_variant_matrix.rs` |
| 642 | 642 | `crates/pks-distributed/src/remote_backend/storage_impl/trait_impl.rs` |
| 622 | 622 | `crates/pks-datafusion/src/arrow_conv/zero_copy.rs` |
| 619 | 619 | `crates/pks-storage/src/pax_backend/utils/pax_io/mod.rs` |
| 543 | 543 | `crates/pks-storage/src/columnar_store/table/mod.rs` |
| 531 | 531 | `crates/pks-mcp/src/admin/import/foreign.rs` |
| 526 | 526 | `crates/pks-mcp/src/admin/import/task.rs` |
| 515 | 637 | `crates/pks-distributed/src/stateless_compute.rs` |
| 515 | 515 | `crates/pks-datafusion/src/pks_provider/dml_impls.rs` |
| 500 | 755 | `crates/pks-sql-compat/src/lib.rs` |
| 497 | 497 | `crates/pks-mcp/src/admin/export.rs` |
| 491 | 511 | `crates/pks-gpu/src/gpu/buffer_ops.rs` |
| 488 | 691 | `crates/pks-distributed/src/proto.rs` |
| 484 | 621 | `crates/pks-common/src/entity/extended_types.rs` |
| 480 | 587 | `crates/pks-bitcask/src/bitcask/engine/insert.rs` |
| 477 | 477 | `crates/pks-datafusion/src/pks_scan_exec/exec_plan.rs` |
| 472 | 592 | `crates/pks-storage/src/pax_backend/hot_region.rs` |
| 467 | 467 | `crates/pks-auth/src/user_registry/persist/mod.rs` |
| 466 | 576 | `crates/pks-crypto/src/crypto/sm4/mod.rs` |
| 465 | 603 | `crates/pks-crypto/src/crypto/sm2/key.rs` |
| 465 | 534 | `crates/pks-distributed/src/transport.rs` |
| 460 | 617 | `crates/pks-distributed/src/two_phase/coordinator.rs` |
| 459 | 624 | `crates/pks-crypto/src/crypto/field/montgomery/types/fp12.rs` |
| 457 | 457 | `crates/pks-executor/src/aggregate/aggregate_helpers.rs` |
| 455 | 574 | `crates/pks-executor/src/pipeline/pipeline_serial.rs` |
| 454 | 454 | `crates/pks-vector/src/storage/vector/self_learning/core.rs` |
| 454 | 454 | `crates/pks-datafusion/src/read_csv_table_fn/mod.rs` |
| 447 | 447 | `crates/pks-distributed/src/runtime/builder.rs` |
| 446 | 582 | `crates/pks-storage/src/columnar_store/block/encoding_select.rs` |
| 446 | 446 | `crates/pks-bitcask/src/bitcask_backend/open.rs` |
| 445 | 445 | `crates/pks-executor/src/columnar_ops/columnar_write.rs` |
| 443 | 588 | `crates/pks-executor/src/intent_gate/gate.rs` |
| 442 | 442 | `src/bin/bench_gpu_vector.rs` |
| 440 | 503 | `crates/pks-mcp/src/admin/roles.rs` |
| 437 | 542 | `crates/pks-distributed/src/scaler.rs` |
| 434 | 564 | `crates/pks-auth/src/session/mod.rs` |
| 434 | 553 | `crates/pks-vector/src/storage/quotient_filter.rs` |
| 433 | 598 | `crates/pks-resp/src/handlers.rs` |
| 433 | 519 | `crates/pks-crypto/src/crypto/ec_jacobian.rs` |
| 432 | 432 | `src/main.rs` |
| 429 | 529 | `crates/pks-common/src/protocol_types/request.rs` |
| 427 | 480 | `crates/pks-mcp/src/admin/cluster.rs` |
| 426 | 426 | `crates/pks-datafusion/src/read_csv_table_fn/lex.rs` |
| 425 | 663 | `crates/pks-crypto/src/crypto/sm9/sign.rs` |
| 422 | 535 | `crates/pks-bitcask/src/bitcask/engine/scan.rs` |
| 421 | 421 | `crates/pks-bitcask/src/bitcask/engine/mod.rs` |
| 418 | 579 | `crates/pks-config/src/lib.rs` |
| 416 | 543 | `crates/pks-crypto/src/crypto/ec.rs` |
| 414 | 414 | `crates/pks-storage/src/pax_backend/pax_scan_filter/scan_filter_impl.rs` |
| 414 | 414 | `crates/pks-storage/src/pax_backend/pax_lazy_stream.rs` |
| 414 | 414 | `crates/pks-bitcask/src/storage_strategy/profile.rs` |
| 412 | 469 | `crates/pks-mcp/src/admin/crypto.rs` |
| 411 | 495 | `crates/pks-crypto/src/crypto/sm4/gcm.rs` |
| 408 | 499 | `crates/pks-graph/src/storage/auto_embed/presets.rs` |
| 402 | 402 | `crates/pks-engine/src/engine_config/apply_diff.rs` |
| 402 | 402 | `crates/pks-common/src/backend_utils/utils/filter/mod.rs` |
| 401 | 401 | `crates/pks-common/src/protocol_types/response/response_impl.rs` |

## 🚫 同事 WIP（13 个，等提交后第五+批处理）

| 核心行 | 总行 | 文件 |
|---:|---:|:---|
| 3062 | 3730 | `crates/pks-sql-compat/src/math_functions.rs` |
| 2749 | 3707 | `crates/pks-sql-compat/src/parser.rs` |
| 2623 | 4025 | `crates/pks-storage/src/pax_backend/utils/pax_io_v5.rs` |
| 1500 | 1500 | `crates/pks-executor/src/columnar_ops/pax_query.rs` |
| 1429 | 2140 | `crates/pks-datafusion/src/context.rs` |
| 1414 | 2011 | `crates/pks-sql-compat/src/date_functions.rs` |
| 1370 | 2857 | `crates/pks-datafusion/src/router.rs` |
| 1284 | 2463 | `crates/pks-storage/src/pax_backend/utils/pax_io_column.rs` |
| 902 | 1410 | `crates/pks-executor/src/insert.rs` |
| 875 | 1200 | `crates/pks-storage/src/pax_backend/utils/pax_stream.rs` |
| 873 | 1366 | `crates/pks-datafusion/src/mysql_type_bridge.rs` |
| 695 | 829 | `crates/pks-bitcask/src/bitcask/journal/core.rs` |
| 486 | 980 | `crates/pks-executor/src/update.rs` |

## ⏭️ 豁免（3 个）

| 核心行 | 原因 | 文件 |
|---:|:---|:---|
| 1366 | 1739 | `crates/pks-storage/src/pax_backend/backend_impl.rs` |
| 718 | 1060 | `crates/pks-common/src/storage_backend/storage_trait.rs` |
| 573 | 794 | `crates/pks-bitcask/src/bitcask_backend/backend_impl.rs` |
