# AUDIT-REPORT: src/executor/field_security.rs + src/storage/field_index/

## 范围与基线

| 项目 | 内容 |
|---|---|
| 模块 | `src/executor/field_security.rs` + `src/storage/field_index/` |
| 文件 | `field_security.rs`(151L) + `field_index/mod.rs`(14L) + `field_index/index.rs`(79L) + `field_index/bitmap.rs`(114L) + `field_index/tests.rs`(52L) |
| 总行数 | 410 |
| 审计方法 | 100% 源码精读 + AUDIT-SOP 12 类 + grep 全调用点核验 |
| 调用点核验 | `FieldSecurity::from_table` → select.rs:230,322 / compound/single_table.rs:235 / compound/join.rs:238 — 4处全部存活 / `security.apply` → select_postprocess.rs:105 / single_table.rs:255 / join.rs:248 — 3处全部存活 / `field_index::{Bitmap,FieldIndex}` → planner/types.rs:1 (仅类型定义，未实例化) / tests/storage_core_boundary_tests.rs / tests/storage_bitmap_zonemap_boundary_tests.rs — 仅测试使用 |

## 调用点核验

```text
FieldSecurity::from_table
├── src/executor/select.rs:230         (SELECT 主路径)
├── src/executor/select.rs:322         (SELECT 短路径)
├── src/executor/compound/single_table.rs:235  (单表复合查询)
└── src/executor/compound/join.rs:238          (JOIN 查询)

security.apply
├── src/executor/select_postprocess.rs:105     (row_to_map 投影)
├── src/executor/compound/single_table.rs:255  (单表复合查询)
└── src/executor/compound/join.rs:248          (JOIN 查询)

storage::field_index::{Bitmap, FieldIndex}
├── src/storage/planner/types.rs:1            (IndexLookupResult 类型定义)
├── tests/storage_core_boundary_tests.rs      (边界测试)
└── tests/storage_bitmap_zonemap_boundary_tests.rs (位图边界测试)
    ⚠️ IndexLookupResult 从未在生产代码实例化
    ⚠️ 生产路径实际字段索引 = bitcask/field_index/FieldIndexManager (HashSet Posting List)
```

## 审计发现

### 🟡-1 NFC 规范化每次检查都分配新 String

- **文件**: `field_security.rs:20-25` + `field_security.rs:125-131`
- **代码**:
  ```rust
  fn normalize_field_name(s: &str) -> String {
      use unicode_normalization::UnicodeNormalization;
      s.nfc().collect()  // 每次调用分配新 String
  }

  pub fn is_hidden(&self, field: &str) -> bool {
      self.hidden.contains(&normalize_field_name(field))  // 每次 lookup 分配
  }
  ```
- **问题**: `is_hidden` 和 `is_sensitive` 对每行每字段都调用 `normalize_field_name`，产生临时 `String` 分配。N 行 × M 字段 = N×M 次堆分配。
- **AUDIT-SOP 归类**: Resource/Cache lifecycle（不必要的堆分配）
- **影响**: 大结果集（万行级）SELECT 查询性能下降；`mask_value` 在结果构建热路径中被调用
- **建议**: 在 `FieldDef` 构建时预计算 `normalized_name` 并缓存；`HashSet` 改为 `HashSet<String>` 预填充规范化名，lookup 时直接比较 `&str`

### 🟡-2 `from_table` 对未知表静默返回空策略

- **文件**: `field_security.rs:105-114`
- **代码**:
  ```rust
  if let Some(entity) = entity_graph.get(table) {
      for f in &entity.fields {
          if f.hidden { hidden.insert(...); }
          if f.sensitive { sensitive.insert(...); }
      }
  }
  // 表不存在于 entity_graph 时，hidden/sensitive 保持为空
  ```
- **问题**: 若 `table` 不在 `entity_graph` 中（竞态删除、配置错误、冷表未加载），`FieldSecurity` 不应用任何安全策略。所有字段原样返回。
- **AUDIT-SOP 归类**: Fail-open（schema 缺失时安全策略失效）
- **影响**: 低危——SELECT 路径在 `entity_graph` 缺失时通常提前返回空结果；但若存在时序窗口（entity 刚删除而查询未校验），敏感字段可能泄露
- **建议**: 增加防御性默认策略（如 `hidden` 包含常见敏感字段名 `password`, `token`, `secret`），或在 `from_table` 中记录 `tracing::warn!` 提示 schema 缺失

### 🟡-3 `field_index/` 生产死代码（仅测试使用）

- **文件**: `src/storage/field_index/{mod,index,bitmap}.rs` + `src/storage/planner/types.rs`
- **问题**: `src/storage/field_index/` 定义了 `FieldIndex`（字段→值→Bitmap 倒排索引）和 `Bitmap`（紧凑位图）。grep 全仓核验：
  - 生产代码：仅 `planner/types.rs` 在 `IndexLookupResult` 结构体中引用 `Bitmap` 作为类型；但 `IndexLookupResult` **从未被实例化**（无 `IndexLookupResult { bitmap: ..., matched_count: ... }` 调用点）。
  - 实际生产字段索引路径：`bitcask/field_index/FieldIndexManager` + `FieldPostingIndex`（HashSet<record_ptr> posting list），完全不同的实现。
  - `field_index/` 仅被 `tests/storage_core_boundary_tests.rs` 和 `tests/storage_bitmap_zonemap_boundary_tests.rs` 直接实例化。
- **AUDIT-SOP 归类**: Dead code with bugs（死代码占用 API 面 + pub re-export 误导）
- **影响**: `storage/mod.rs:77` 将 `Bitmap` 和 `FieldIndex` re-export 到库公共 API，外部用户可能误用；维护者需同时维护两套字段索引实现
- **建议**: 将 `src/storage/field_index/` 标记 `#[deprecated]` 并迁移测试到 `bitcask/field_index/`；或将其改造为 `bitcask/field_index/` 的 Bitmap 后端（统一实现）

### 🟡-4 `Bitmap::set` 静默丢弃超界位置

- **文件**: `field_index/bitmap.rs:32-35`
- **代码**:
  ```rust
  pub fn set(&mut self, pos: u32) {
      if pos >= MAX_BITMAP_BITS {  // 65536
          return;  // 静默忽略
      }
      ...
  }
  ```
- **问题**: `MAX_BITMAP_BITS = 65536` 是文档声明的 Region 容量上限。若调用方传入 `pos >= 65536`（如 Region 扩容后未更新索引），`set` 不 panic 也不返回错误，索引 silently 漏写。
- **AUDIT-SOP 归类**: Fail-open（越界写入静默降级）
- **影响**: Region 扩容或计数错误时，部分记录的字段索引缺失，查询返回假阴性（漏行）
- **建议**: 至少增加 `tracing::warn!` 日志；理想做法是返回 `Result<(), PositionOverflow>` 让调用方感知

### 🟡-5 `FieldIndex` 仅支持字符串值，无数值/范围查询

- **文件**: `field_index/index.rs:28-34`
- **代码**: `add_record(&mut self, field_name: &str, value: &str, record_idx: u32)`
- **问题**: `FieldIndex` 的 value 类型固定为 `&str`。数值型字段（`status: 1`）或日期字段需先转为字符串才能索引，丧失范围查询能力。
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（接口类型限制导致功能缺失）
- **影响**: `FieldIndex` 无法支撑 `WHERE status > 5` 或 `WHERE created_at > '2024-01-01'`；实际 `bitcask/field_index/` 通过 `normalize.rs` 处理类型标准化
- **建议**: 若保留 `FieldIndex`，引入 `enum IndexValue { Str(String), I64(i64), F64(f64) }` 泛型化 value；若确认死代码，直接删除

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|---|---|---|
| 1. Use-after-free | ✅ 无 | 无 unsafe / 裸指针 |
| 2. Logic-right, Physics-wrong | 🟡 🟡-5 | FieldIndex 字符串接口丧失范围查询能力 |
| 3. Built-but-not-wired | 🟡 🟡-3 | field_index/ 有实现但生产路径不使用 |
| 4. Fail-open | 🟡 🟡-2/🟡-4 | 未知表无安全策略 / Bitmap 越界静默丢弃 |
| 5. Hash collision | ✅ 无 | NFC 规范化后 HashSet 匹配正确 |
| 6. Fire-and-forget | ✅ 无 | 同步操作 |
| 7. TOCTOU | ✅ 无 | FieldSecurity 不涉及并发读写 |
| 8. Resume/Checkpoint | N/A | 无状态操作 |
| 9. Comment deception | ✅ 无 | 注释准确描述 hidden/sensitive 语义 |
| 10. Injection surface | ✅ 无 | 字段名仅用于匹配，无执行 |
| 11. Dead code with bugs | 🟡 🟡-3 | field_index/ 生产死代码 |
| 12. Resource/Cache lifecycle | 🟡 🟡-1 | NFC 规范化每次分配 String |

## 结论

`field_security.rs` 安全逻辑正确（NFC 规范化、hidden/sensitive 分离、mask 规则完整），主要问题是 **性能**（🟡-1 NFC 每查分配）和 **未知表降级**（🟡-2）。`src/storage/field_index/` 是 **生产死代码**（🟡-3）：实际字段索引走 `bitcask/field_index/FieldIndexManager`，`field_index/` 仅被边界测试引用。死代码本身无内存安全问题，但占用公共 API 面（`storage::Bitmap` / `storage::FieldIndex` re-export）且 `Bitmap::set` 有静默越界行为（🟡-4）。

**建议修复优先级**: 🟡-1 > 🟡-3 > 🟡-2 > 🟡-4 > 🟡-5
