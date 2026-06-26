# 配置系统 测试场景清单

> 关联模块：`src/config/`（`PksConfig` / `ConfigHierarchy` / `ConfigOverride` / 环境变量覆盖）
> 关联铁律：铁律 19（错误链 Display/Debug）、铁律 20（环境变量覆盖）、铁律 1（Plan 1 配置与错误处理）
> 主测试文件：`tests/config_tests.rs`；交叉引用：`tests/config_env_override_tests.rs`、`tests/config_hierarchy_tests.rs`、`tests/config_merge_tests.rs`、`tests/config_migration_tests.rs`、`tests/config_override_tests.rs`、`tests/config_subconfigs_tests.rs`

## 1. 模块概述

配置系统是 Plan 1 的产物，承担 PKS-DB 的全部参数加载与校验：

- **接口层序列化**：`PksConfig` 通过 TOML 读写 `pks.toml`（DSQP 协议接口层铁律）
- **层级优先级**：环境变量 `PKS_*` > table override > instance override > global TOML > 默认值
- **校验**：`validate()` 拒绝非法值（region_size=0、hnsw.m=0、bm25.b 越界、bm25.k1=0、max_entries=0、version 非法）
- **向后兼容**：未知字段不阻断加载（serde `deny_unknown_fields` 关闭）
- **错误链**：`ConfigParse` 实现了 `source()` 返回底层 `toml::de::Error`（铁律 19）

## 2. 当前测试覆盖场景（tests/config_tests.rs，24 个测试）

| # | 测试名 | 类型 | 场景描述 |
|---|--------|------|----------|
| 1 | `default_config_matches_hardcoded_values` | 正常路径 | 默认值与硬编码值逐字段精确匹配（17 个字段） |
| 2 | `config_load_save_roundtrip` | 正常路径 | save → load 字段一致（往返） |
| 3 | `config_partial_load_fills_defaults` | 边界值 | 部分 TOML 加载，缺失字段由 serde default 填充 |
| 4 | `config_load_invalid_toml_returns_error` | 错误路径 | 非法 TOML（缺闭合括号）返回错误 + `source()` 非空（铁律 19） |
| 5 | `config_load_nonexistent_file_returns_error` | 错误路径 | 文件不存在返回错误 |
| 6 | `config_validate_rejects_wrong_version` | 错误路径 | version=999 被拒 |
| 7 | `config_validate_rejects_invalid_region_size` | 错误路径 | region_size_mb=0 被拒 |
| 8 | `config_validate_rejects_invalid_hnsw_m` | 错误路径 | hnsw.m=0 被拒 |
| 9 | `config_validate_rejects_bm25_b_out_of_range` | 错误路径 | bm25.b=1.5 被拒 |
| 10 | `config_validate_rejects_bm25_k1_zero` | 错误路径 | bm25.k1=0.0 被拒 |
| 11 | `config_bm25_b_zero_is_preserved` | 边界值 | bm25.b=0.0 合法并保留（不做长度归一化） |
| 12 | `config_bm25_b_one_is_valid_boundary` | 边界值 | bm25.b=1.0 合法（上界） |
| 13 | `config_flush_interval_zero_is_preserved` | 边界值 | flush_interval_ms=0（同步刷盘）保留 |
| 14 | `config_similarity_threshold_zero_is_preserved` | 边界值 | similarity_threshold=0.0 保留 |
| 15 | `config_load_example_file` | 正常路径 | 加载 `examples/pks.toml`（用 CARGO_MANIFEST_DIR，不依赖工作目录） |
| 16 | `config_hierarchy_respects_precedence` | 层级优先级 | global(50) < instance(80) < table(120) |
| 17 | `config_hierarchy_explicit_default_overrides_global` | 层级优先级 | instance override 覆盖 global |
| 18 | `config_hierarchy_unset_fields_fall_back` | 层级优先级 | 未覆盖字段沿用 global |
| 19 | `config_validate_rejects_max_entries_zero` | 错误路径 | semantic_cache.max_entries=0 被拒 |
| 20 | `pks_config_roundtrip_toml` | 正常路径 | TOML 往返（重复 #2，迁移自 src/） |
| 21 | `pks_config_load_partial_fills_defaults` | 边界值 | 部分加载填默认（重复 #3） |
| 22 | `pks_config_validation_rejects_invalid` | 错误路径 | region_size=0 被拒（重复 #7） |
| 23 | `config_unknown_field_does_not_block_load` | 向后兼容 | 未知 section/field 不阻断加载 |
| 24 | `config_valid_file_has_no_unknown_fields` | 回归 | 合法配置无 unknown field warning |

## 3. 覆盖的分支 / 错误路径 / 边界条件

### 3.1 错误路径（已覆盖）

| 校验分支 | 输入 | 覆盖测试 |
|----------|------|----------|
| TOML 解析失败 | `[bm25` 缺括号 | #4 |
| 文件不存在 | `/nonexistent/...` | #5 |
| version 非法 | 999 | #6 |
| region_size_mb = 0 | 0 | #7 #22 |
| hnsw.m = 0 | 0 | #8 |
| bm25.b 越界 | 1.5 | #9 |
| bm25.k1 = 0 | 0.0 | #10 |
| max_entries = 0 | 0 | #19 |

### 3.2 边界值（已覆盖）

| 字段 | 边界值 | 覆盖测试 |
|------|--------|----------|
| bm25.b | 0.0（合法零值保留） | #11 |
| bm25.b | 1.0（合法上界） | #12 |
| flush_interval_ms | 0（同步刷盘） | #13 |
| similarity_threshold | 0.0 | #14 |

## 4. 并发 / 隔离场景

配置系统当前**无并发测试**。`ConfigHierarchy` 的 `set_instance` / `set_table` / `get` 是否线程安全未验证。见审核者补充 6.3。

## 5. 回归 / Golden 行为

- **golden 基线**：`PksConfig::default()` 的 17 个字段值是 golden 值（#1），任何字段漂移即回归失败。
- **往返等价**：save → load 必须 `assert_eq!(original, loaded)`（#2 #20）。
- **错误链不断裂**：`config_load_invalid_toml_returns_error` 显式断言 `source().is_some()`（铁律 19 回归线）。

## 6. 审核者补充场景（待执行者补测试）

> 注：本节只列 `config_tests.rs` 主文件的缺口；环境变量覆盖（铁律 20）的缺口见 `config_env_override_tests.rs` 对应清单。

### 6.1 边界值与极值（validate 分支盲区）

1. **负数输入**：region_size_mb = -1、hnsw.m = -1、max_entries = -1 是否被拒？（当前只测了 0）
2. **上界极值**：region_size_mb = u64::MAX、hnsw.m = usize::MAX 是否导致溢出/panic？
3. **bm25.b 负值**：bm25.b = -0.1 是否被拒？（当前只测了 0 和 1.5）
4. **bm25.k1 负值**：bm25.k1 = -1.0 是否被拒？
5. **hnsw.ef_construction = 0 / ef_search = 0**：是否合法？是否应被拒？
6. **flush_interval_ms 极大值**：是否导致定时器溢出？
7. **f32 精度边界**：bm25.b = 0.7500001 是否被当成 0.75（浮点比较精度）？
8. **字符串字段空值**：tls_min_version = ""、空字符串 table 名是否合法？

### 6.2 环境变量覆盖（铁律 20，交叉引用）

> 铁律 20 要求 `PKS_<SECTION>_<FIELD>` 覆盖 TOML。需在 `config_env_override_tests.rs` 验证：

9. **每个可覆盖字段**：bitcask.region_size_mb、hnsw.ef_search、bm25.k1、security.tls_min_version 等至少各 1 个覆盖测试。
10. **非法环境变量值**：`PKS_BITCASK_REGION_SIZE_MB=abc`（非数字）、`PKS_BM25_K1=`（空）应返回 `ConfigError` 而非静默回退。
11. **环境变量优先级**：`PKS_*` > table override > instance override > global，需组合验证。
12. **环境变量与非法 TOML 共存**：TOML 非法但环境变量合法时，应报 TOML 错误还是用环境变量？（语义需明确）

### 6.3 并发与隔离

13. **ConfigHierarchy 并发读写**：多线程同时 `set_instance` + `get`，是否需要内部锁？当前无 `RwLock`/`Mutex`，可能 data race。
14. **运行时热更新**：Plan 5 S5.20 引入 `ArcSwap<PksConfig>` 原子切换，需验证切换瞬间正在执行的 query 看到的是旧或新配置（不可撕裂）。
15. **多实例配置隔离**：两个 `PksDb` 实例的 `ConfigHierarchy` 是否独立？（交叉引用 multi_instance.md 第 6.3 节）

### 6.4 序列化与兼容性

16. **TOML 类型不匹配**：k1 = "abc"（字符串当 f32）、region_size_mb = 1.5（浮点当整数）应返回明确错误。
17. **深层嵌套 unknown field**：`[bitcask.unknown.deep]` 多层未知是否都被忽略？
18. **配置迁移**：`config_migration_tests.rs` 是否覆盖 v0.5 → 当前版本的字段重命名/删除？
19. **save 权限错误**：save 到只读目录/无权限路径应返回明确错误（当前只测 load 错误）。
20. **save 覆盖已有文件**：save 到已存在文件是否原子替换（写一半崩溃不应损坏原文件）？

### 6.5 安全攻击面

21. **TOML 炸弹**：超大嵌套/重复 key 导致解析 OOM 或栈溢出（toml crate 是否有深度限制）。
22. **路径穿越**：table 名/instance 名含 `../` 是否导致配置写到预期外路径。
23. **敏感字段日志泄漏**：`security.key_zeroize` 等字段在 error! 日志中是否暴露（铁律 19 Display 不含内部路径）。

### 6.6 性能退化

24. **大配置加载延迟**：含上千个 table override 的 TOML 加载是否线性退化。
25. **validate 全字段扫描成本**：每次 `get()` 是否触发完整 validate（应缓存）。

## 7. 当前门禁状态

- `cargo test --test config_tests`：✅ 24 个测试通过。
- 交叉文件（env_override / hierarchy / merge / migration / override / subconfigs）：需独立统计覆盖率。
- `cargo test --all-targets`：❌ 未通过（Plan 0 未完成）。
- 覆盖率报告：❌ 未产出。
- **结论**：主文件覆盖了 validate 主干分支与边界零值，但负数/上界极值、环境变量覆盖完整性、ConfigHierarchy 并发安全、配置迁移均为盲区，须按第 6 节补齐。
