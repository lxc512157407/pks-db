# config/mod.rs 审计报告

> 审核日期: 2026-08-07 | 审核人: AUDIT-SOP 逐模块复核
> 覆盖文件: src/config/mod.rs (181L)
> 注: config/ 其他子模块（env_override/hierarchy/override/cluster/merge/subconfigs/override_types）已由 config-env_hierarchy_override.md + misc-config-cache-cli.md + config-override_types-gpu_diag.md 覆盖

---

## 模块概览

| 文件 | 行数 | 职责 |
|------|------|------|
| src/config/mod.rs | 181 | PksConfig 结构体 + load/save/validate + 子模块导出 |

---

## 审计发现

### 🟡-1: validate() 缺少跨字段一致性校验

**文件**: `src/config/mod.rs:116-164`
**严重度**: 🟡 低 (单字段上限已覆盖，但组合约束缺失)

**描述**:
`validate()` 仅检查单字段范围（`region_size_mb`、`hnsw.m`、`bm25.k1/b`、`semantic_cache.max_entries`），未检查字段间的逻辑约束。例如：
- `cluster.mode == Disaggregated` 时 `storage.backend` 不应为 `LocalFile`（存算分离要求远程存储）
- `security.auth.enabled == true` 时 `security.rbac` 配置应存在
- `hnsw.m` 与 `hnsw.ef_construction` 的比例关系（通常 `ef_construction >= m`）

**建议**: 在 `validate()` 末尾添加跨字段一致性检查，或拆分 `validate_cluster()` / `validate_security()` 等方法。

---

### 🟡-2: validate() 未在 Default::default() 后自动调用

**文件**: `src/config/mod.rs:61-78`
**严重度**: 🟡 低 (用户通常显式调用 validate，但 API 未强制)

**描述**:
`PksConfig::default()` 返回的配置不经过 `validate()`。如果用户代码走 `PksConfig::default()` → `save()` → `load()` 路径，中间态可能包含无效值（尽管 default() 本身返回合法值，但未来新增字段时容易忘记同步更新 default 和 validate）。

**建议**: 在 `load()` 末尾调用 `validate()`（当前已做），但也在 `save()` 前调用一次 `validate()`，或至少文档化"save 前需自行 validate"的契约。

---

## 正面发现（已正确实现）

1. **serde_ignored 未知字段检测** (mod.rs:88-98): `PksConfig::load()` 使用 `serde_ignored::deserialize` 收集并 warn 未知字段，对标 PostgreSQL/TiKV 行为。

2. **pks_atomic_write 配置持久化** (mod.rs:109-111): `save()` 使用 `pks_atomic_write`（tmp→fsync→rename→fsync 父目录），断电安全。这是审计修复的成果。

3. **配置上限约束** (mod.rs:128-161): `region_size_mb > 4096`、`hnsw.m > 512`、`semantic_cache.max_entries > 1_000_000` 均有明确上限和错误信息。

4. **环境变量覆盖分层** (mod.rs:100-101): `load()` 先 TOML → fill_defaults → env_override，符合铁律 20（env override 最后生效）。

---

## 总结

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 must-fix | 0 | - |
| 🟠 should-fix | 0 | - |
| 🟡 suggestion | 2 | 跨字段校验 + validate 时机 |

**整体评价**: config/mod.rs 作为配置 facade，逻辑简洁，安全属性（unknown field detection、atomic write、upper bounds）均已到位。两个 🟡 发现均为防御深度不足，不影响当前调用路径正确性。
