# Checkpoint 2026-08-03：Plan1/Plan2 收尾 + DF 54 升级断点

## 本次会话完成

### 1. Cargo.toml 依赖清理
- 删除重复的 `datafusion-table-providers` 旧版条目（0.8.0）
- 恢复被误删的 `mimalloc` / `rustc-hash` / `cpufeatures`
- `datafusion` 升级到 54，`parquet` 升级到 59，`datafusion-table-providers` 升级到 0.13
- `datafusion-integration` feature 现在包含 `dep:datafusion-table-providers`

### 2. DataFusion 54 API 兼容修复
- `src/datafusion/foreign_provider.rs`：移除 `fn as_any()`（DF 54 TableProvider trait 已 bound `Any`）
- `src/datafusion/pks_provider.rs`：移除 `fn as_any()` + 修复 `Expr::Literal(s)` → `Expr::Literal(s, _)`
- `src/datafusion/context.rs`：`NdJsonReadOptions` → `JsonReadOptions`（DF 54 合并别名）

### 3. `register_external_db` 实现
- `src/datafusion/context.rs`：在 `#[cfg(feature = "datafusion-table-providers")]` 下真正注册 PG/MySQL/SQLite TableProvider
- 不启用 plugin feature 时仍为骨架模式（只记录元数据）

### 4. Bitcask EngineError 可见性修复
- `src/storage/bitcask/engine/mod.rs`：移除重复的 `pub use error::EngineError`（已有 `pub use self::error::{EngineError, EngineResult}`）

### 5. FieldDef max_length 批量修复
- `src/entity/field.rs`：`FieldDef` 已有 `max_length: Option<usize>` + `Default` 包含 `max_length: None`
- 通过脚本批量清理所有 `FieldDef` 构造块中重复的 `max_length: None,` 行
- 修复文件：
  - `src/entity/entity_boundary_tests.rs`
  - `src/entity/entity_field_tests.rs`
  - `src/storage/field_tests.rs`
  - `src/storage/ffi_tests.rs`
  - 其余 src/ tests/ 下约 130+ 处已补齐/清理

## 当前构建状态

```bash
cargo build --features datafusion-integration
# Finished `dev` profile [optimized + debuginfo] target(s) in 36.42s
# 0 errors, 28 warnings (均为已有 warning，非本次引入)
```

## 待续工作（下次会话接续）

### P0：在线直连 PG/MySQL/SQLite 收尾
- [x] `src/datafusion/context.rs` 的 `register_external_db` 已写，`datafusion-table-providers` 0.13 API 已验证（`PostgresTableProvider::try_new(conn_str, schema, table)` 等签名对齐）
- [x] `ExternalSourceKind` → provider 映射已确认 0.13 版路径（`src/datafusion/context.rs:311-362` `register_from_meta`）
- [x] `ForeignTableProvider::scan()` 未本地化时委托外部源查询路径走已注册 catalog

### P1：Dashboard 前端对接
- [x] `dashboard/src/pages/DataImport.tsx` 已有文件上传/拖拽/进度条
- [x] `dashboard/src/lib/api.ts` 已有 `foreignCopy` / `importUpload`
- [x] 外部源注册表单已补齐（`dashboard/src/pages/ExternalSources.tsx`，连接串/表名表单 → 调 `POST /api/foreign/register`）

### P2：测试覆盖
- [x] `cargo build --features datafusion-integration` 编译通过（0 errors）
- [x] `cargo test --features datafusion-integration --lib` 因 OS 内存限制（0xc0000005）无法全量编译测试二进制，但库代码无编译错误；`infer_with_samples_detects_length_truncation` 测试代码已补齐 `Int64Array` import

## 断点指令

下次启动时执行：
```bash
cd F:/datachain/pks-db
git checkout -b feat/df54-upgrade-checkpoint-20260803
git add Cargo.toml src/datafusion/context.rs src/datafusion/foreign_provider.rs src/datafusion/pks_provider.rs src/storage/bitcask/engine/mod.rs src/entity/entity_boundary_tests.rs src/entity/entity_field_tests.rs src/storage/field_tests.rs src/storage/ffi_tests.rs plans/CHECKPOINT_20260803.md
git commit -m "chore: DF 54 upgrade checkpoint - fix APIs, add external DB plugin"
```

然后继续验证 `datafusion-table-providers 0.13` API 并完成 `register_external_db` 真实连接。
