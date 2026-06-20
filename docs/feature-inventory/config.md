# Plan 0 / S0.7 Config 配置系统功能点清单

## 原始文件基准

- 基准来源：**无 baseline 原始版本**
- 声明：config 是 Plan 1 新增模块，git 历史中从未被删除，无 `baseline/original/` 原始版本。基于当前代码盘点。
- 当前代码位置：
  - `src/config/mod.rs`（核心 `PksConfig` / `load` / `save` / `validate`）
  - `src/config/subconfigs.rs`（子配置结构 `BitcaskConfig` / `HnswConfig` / `Bm25Config` 等）
  - `src/config/hierarchy.rs`（`ConfigHierarchy` 分层查找）
  - `src/config/r#override.rs`（`ConfigOverride` 系列）
  - `src/config/override_types.rs`（各 Override 类型）
  - `src/config/merge.rs`（`fill_defaults`）
  - `src/config/env_override.rs`（铁律 20 环境变量覆盖）
- 测试位置：`tests/config_tests.rs`（24 测试）+ `tests/config_*_tests.rs` 系列

## 功能点盘点

| # | 功能点 | 类型 | 当前代码位置 | 测试覆盖 | 处置 |
|---|---|---|---|---|---|
| CFG-01 | `PksConfig::default()` 全字段默认值（version/bitcask/hnsw/bm25/semantic_cache/learning/security/plugins） | public API | `mod.rs:50-63` | ✅ `config_tests.rs:13-31 default_config_matches_hardcoded_values` | 保留 |
| CFG-02 | `PksConfig::load(path)` TOML 加载（含未知字段 Warning） | public API | `mod.rs:68-88` | ✅ `config_tests.rs:34-41 config_load_save_roundtrip` / `:319-334 config_unknown_field_does_not_block_load` | 保留 |
| CFG-03 | `PksConfig::save(path)` 导出 TOML | public API | `mod.rs:91-96` | ✅ `config_tests.rs:34-41`（roundtrip 间接覆盖） | 保留 |
| CFG-04 | `PksConfig::validate()` 合法性校验 | public API | `mod.rs:99-128` | ✅ `config_tests.rs:89-96/99-103/106-110/113-117/120-124/273-283`（6 个 validate 分支） | 保留 |
| CFG-05 | validate 拒绝 version 不匹配 | 错误路径 | `mod.rs:100-105` | ✅ `config_tests.rs:89 config_validate_rejects_wrong_version` | 保留 |
| CFG-06 | validate 拒绝 bitcask.region_size_mb == 0 | 错误路径 | `mod.rs:106-110` | ✅ `config_tests.rs:99 config_validate_rejects_invalid_region_size` | 保留 |
| CFG-07 | validate 拒绝 hnsw.m == 0 | 错误路径 | `mod.rs:111-113` | ✅ `config_tests.rs:106 config_validate_rejects_invalid_hnsw_m` | 保留 |
| CFG-08 | validate 拒绝 bm25.k1 <= 0.0 | 错误路径 | `mod.rs:114-116` | ✅ `config_tests.rs:120 config_validate_rejects_bm25_k1_zero` | 保留 |
| CFG-09 | validate 拒绝 bm25.b 超出 [0,1] | 错误路径 | `mod.rs:117-121` | ✅ `config_tests.rs:113 config_validate_rejects_bm25_b_out_of_range` / `:143 config_bm25_b_one_is_valid_boundary` | 保留 |
| CFG-10 | validate 拒绝 semantic_cache.max_entries == 0 | 错误路径 | `mod.rs:122-126` | ✅ `config_tests.rs:273 config_validate_rejects_max_entries_zero` | 保留 |
| CFG-11 | 部分 TOML 加载缺失字段自动填充默认值（`#[serde(default)]`） | 行为 | `mod.rs:74-76` | ✅ `config_tests.rs:44-58 config_partial_load_fills_defaults` / `:300-307 pks_config_load_partial_fills_defaults` | 保留 |
| CFG-12 | 非法 TOML 返回错误 + source 链保留底层 toml::de::Error（铁律 19） | 错误路径/错误链 | `mod.rs:74-76` | ✅ `config_tests.rs:63-80 config_load_invalid_toml_returns_error`（含 source() 断言） | 保留 |
| CFG-13 | 不存在的文件路径返回错误 | 错误路径 | `mod.rs:69` | ✅ `config_tests.rs:83 config_load_nonexistent_file_returns_error` | 保留 |
| CFG-14 | 合法零值保留：bm25.b = 0.0 | 边界值 | `mod.rs:117` | ✅ `config_tests.rs:129-140 config_bm25_b_zero_is_preserved` | 保留 |
| CFG-15 | 合法零值保留：bitcask.flush_interval_ms = 0（同步刷盘） | 边界值 | `mod.rs`（默认值） | ✅ `config_tests.rs:150-161 config_flush_interval_zero_is_preserved` | 保留 |
| CFG-16 | 合法零值保留：semantic_cache.similarity_threshold = 0.0 | 边界值 | `mod.rs`（默认值） | ✅ `config_tests.rs:164-174 config_similarity_threshold_zero_is_preserved` | 保留 |
| CFG-17 | bm25.b = 1.0 为合法边界值 | 边界值 | `mod.rs:117` | ✅ `config_tests.rs:143-147 config_bm25_b_one_is_valid_boundary` | 保留 |
| CFG-18 | `examples/pks.toml` 示例文件可加载（CARGO_MANIFEST_DIR 绝对路径） | 集成/回归 | `mod.rs:68` | ✅ `config_tests.rs:179-186 config_load_example_file` | 保留 |
| CFG-19 | 未知字段不阻止加载（向后兼容，铁律 S1.33） | 向后兼容 | `mod.rs:73-83` | ✅ `config_tests.rs:319-334 config_unknown_field_does_not_block_load` | 保留 |
| CFG-20 | 合法配置无未知字段时加载无 warning（回归测试） | 回归 | `mod.rs:77-83` | ✅ `config_tests.rs:338-350 config_valid_file_has_no_unknown_fields` | 保留 |
| CFG-21 | `ConfigHierarchy::new(global)` 构造分层查找 | public API | `hierarchy.rs` | ✅ `config_tests.rs:191-225 config_hierarchy_respects_precedence` | 保留 |
| CFG-22 | `ConfigHierarchy::get(instance, table)` 优先级：table > instance > global | public API/行为 | `hierarchy.rs` | ✅ `config_tests.rs:191-225 config_hierarchy_respects_precedence`（三档优先级断言） | 保留 |
| CFG-23 | `ConfigHierarchy::set_instance` / `set_table` 显式 override 覆盖 global | public API/行为 | `hierarchy.rs` | ✅ `config_tests.rs:228-245 config_hierarchy_explicit_default_overrides_global` | 保留 |
| CFG-24 | 未覆盖字段回退 global（override 仅覆盖指定字段） | 行为 | `hierarchy.rs` | ✅ `config_tests.rs:248-267 config_hierarchy_unset_fields_fall_back` | 保留 |
| CFG-25 | TOML save→load 往返字段一致（roundtrip） | 回归 | `mod.rs:68/91` | ✅ `config_tests.rs:289-296 pks_config_roundtrip_toml` | 保留 |

## 功能保全状态

- 原始功能点总数：0（新模块，无原始版本）
- 当前功能点总数：25
- 当前明确保留：25（全部为新模块自有功能，不存在"功能丢失"风险）
- 明确丢失：0
- 新增功能：25（全部由 Plan 1 引入）
- 测试覆盖：25/25 全部覆盖（24 个测试，多个测试覆盖多分支）

## 覆盖率门禁状态

- 当前功能点总数：25
- 测试覆盖：24 测试覆盖 25 个功能点（部分测试一次覆盖多个分支）
- 明确丢失：0
- 当前门禁：⚠️ 行为覆盖已达标，但未提供基于源码的代码覆盖率报告。Plan 0 / 新增或改动代码 ≥95% 须补覆盖率报告。
- **特别说明**：config 是 Plan 1 新增模块，不适用"基于原始源码统计覆盖率"门禁（无原始版本）。适用"新增或改动代码 ≥95%"门禁。

## 审核者补充场景（待补测）

> 审核者基于配置系统/云原生部署经验补充，执行者须返补。

1. **环境变量覆盖（铁律 20）**：`PKS_BITCASK_REGION_SIZE_MB` / `PKS_HNSW_EF_SEARCH` / `PKS_BM25_K1` / `PKS_SECURITY_TLS_MIN_VERSION` 等环境变量覆盖 TOML 值的测试（当前 config_tests.rs 未直接测，应在 `config_env_override_tests.rs` 确认覆盖）。
2. **环境变量非法值**：`PKS_BM25_K1=abc`（非数字）/ `PKS_HNSW_M=-1`（负数）应返回 `ConfigError`，不静默回退。
3. **环境变量优先级**：env > table > instance > global TOML > 默认值，须补 5 级冲突的端到端用例。
4. **并发 load**：多线程同时 `PksConfig::load()` 同一文件，应无竞争（当前未测并发）。
5. **save 权限错误**：`save()` 写入只读目录 / 不存在目录应返回错误（当前只测 roundtrip 成功路径）。
6. **大配置压力**：100+ 字段 / 深度嵌套的 TOML 加载性能与正确性。
7. **version 迁移**：从 version=0 迁移到 version=1 的行为（当前只测 version 不匹配报错，未测迁移路径）。
8. **Docker/K8s 注入场景**：通过 `env` configMap 注入配置，无 TOML 文件时纯环境变量加载。
9. **TOML 注入安全**：配置文件含 `[[bitcask]]` 重复段 / 类型混淆（字符串当数字）应明确报错。
10. **ConfigHierarchy 深层覆盖**：instance + table 同时覆盖同一字段的不同子字段，合并结果是否正确。
