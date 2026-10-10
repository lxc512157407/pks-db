# entity/ 模块源码审计报告

> 审计标准：AUDIT-SOP §3 十二类缺陷 + §6 报告模板
> 审计范围：`F:\datachain\pks-db\src\entity\` 全部 15 文件（8 生产 + 7 测试）
> 审计日期：2026-08-06
> 审计人：ZCode

---

## 0. 范围与基线

**生产代码（8 文件）**

| 文件 | 描述 |
|------|------|
| `mod.rs` | 模块声明与公共导出 |
| `entity_def.rs` | EntityDef 定义与字段查询 |
| `field.rs` | FieldDef / FieldType 类型系统 |
| `graph.rs` | RelationGraph 邻接表 + BFS 路径查找 |
| `registry.rs` | 实体注册表实例级 API |
| `relation.rs` | RelationDef / AccessLevel / NamespaceMode |
| `schema.rs` | Schema 自存储（postcard 编码） |
| `extended_types.rs` | ExtendedValue / TypeConverter 扩展类型 |

**测试代码（7 文件）**

| 文件 | 大小 | 描述 |
|------|------|------|
| `entity_boundary_tests.rs` | 29KB | 边界值 + proptest 不变量 |
| `entity_comprehensive_execution_tests.rs` | 25KB | 全面执行测试（覆盖率 95.73% 补充） |
| `entity_field_tests.rs` | 10KB | FieldType/FieldDef 覆盖率测试 |
| `entity_graph_boundary_tests.rs` | 22KB | 图模块边界值深度测试 |
| `entity_graph_bug_verification_tests.rs` | 34KB | 图模块深度 Bug 猎杀 |
| `entity_persist_bug_verification_tests.rs` | 15KB | 持久化层 Bug 猎杀 |
| `entity_relation_tests.rs` | 7KB | RelationDef/AccessLevel 覆盖率测试 |

**基线**：v0.6 Plan 4 P4.R1 收尾，全局静态 `RELATION_GRAPH` / `ENTITY_GRAPH` 已移除，改为实例级 `RelationGraph` + `DashMap<String, EntityDef>`。v0.5 新增 FieldDef 的 `indexed`/`zone_map`/`embed` 属性，Phase 3 扩展了 FieldType 枚举和 ExtendedValue 类型系统。

**未覆盖的 12 类缺陷**：类别 3（假流式）、类别 5（哈希碰撞 key）、类别 7（TOCTOU）、类别 8（续传/检查点）在本模块未发现实例。

---

## 1. 保留勿动(经典组件)

| 组件 | 位置 | 结论 |
|------|------|------|
| `RelationGraph` 邻接表 + BFS | `graph.rs:37-257` | 有向邻接表，visited 防环正确，source==target 零跳短路，via 消歧优先队列设计合理。`classify_path` / `expand_neighbors` / `enqueue_paths` 编排清晰 |
| `registry.rs` 注册/删除顺序 | `registry.rs:20-58` | register 与 remove 均 relation_graph 先、entity_graph 后，方向对齐以自愈合。`register_entity` 使用 owned def 直接 insert，消除 TOCTOU 窗口 |
| `schema.rs` postcard 序列化 | `schema.rs:15-27` | 单一 wire format，错误包装含根因 `PksError::Internal(format!("schema 反序列化失败: {}", e))`，无 JSON/bincode 冗余回退 |
| `FieldDef` 派生宏 | `field.rs:109-141` | `#[serde(default)]` 覆盖所有新增布尔字段，`skip_serializing_if` 处理 `max_length`，Default 语义清晰 |
| `RelationDef` / `AccessLevel` / `NamespaceMode` | `relation.rs:4-31` | 纯数据结构无副作用，`rename_all="lowercase"` serde 标签一致，`#[default]` 为 Region |

---

## 2. 必须修 (🔴)

### 🔴-1 `mod.rs` 未声明两个测试模块（已修复）

**位置**：`mod.rs:33-52`
**类别**：类别 1 — 建好但没接线

**2026-08-07 100% 源码复核**：当前 `mod.rs` 的 `#[cfg(test)]` 块已声明 7 个测试模块（非报告声称的 5 个）：

```rust
#[cfg(test)]
mod entity_boundary_tests;
#[cfg(test)]
mod entity_field_tests;
#[cfg(test)]
mod entity_graph_bug_verification_tests;
#[cfg(test)]
mod entity_persist_bug_verification_tests;
#[cfg(test)]
mod entity_relation_tests;
#[cfg(test)]
mod entity_comprehensive_execution_tests;      // ← 已声明（30 个 #[test]）
#[cfg(test)]
mod entity_graph_boundary_tests;                // ← 已声明（29 个 #[test]）
```

`entity_comprehensive_execution_tests`（30 个测试）和 `entity_graph_boundary_tests`（29 个测试）合计 59 个测试用例当前**会被编译执行**。

**结论**：原 🔴-1 基于过时代码（报告日期 2026-08-06，当时 mod.rs 仅声明 5 个模块）。当前代码已补齐，本 finding 标记为**已修复**。

---

## 3. 应该修 (🟠)

### 🟠-1 `FieldType::Struct` 的 `PartialEq` 只比较部分字段

**位置**：`field.rs:96-103`
**类别**：类别 9 — 注释欺骗 + 类别 4 — fail-open 掩码

`FieldType::PartialEq` 针对 `Struct` 变体手动实现了简化比较：

```rust
(Struct { fields: f1 }, Struct { fields: f2 }) => {
    f1.len() == f2.len()
        && f1.iter().zip(f2.iter()).all(|(a, b)| a.name == b.name && a.field_type == b.field_type)
}
```

注释（line 97）称"简化比较：只比较字段数量和名称"，但代码实际还比较了 `field_type`，注释与实现不一致。更关键的是，**显式忽略了** `primary_key`、`nullable`、`sensitive`、`hidden`、`default`、`indexed`、`zone_map`、`embed`、`max_length` 共 9 个属性。

**攻击向量**：
- 两个 `FieldType::Struct` 仅在 `primary_key` 上不同，`PartialEq` 返回 `true`，但 schema 验证时它们应被视为不同类型
- 如果 `assert_eq!(type_a, type_b)` 在测试中用于断言 schema 一致性，将漏报结构差异

**全代码库影响面**：
- `extended_types.rs:270-276`：`get_type()` 返回 `FieldType::Struct { fields: vec![] }` 丢失字段信息
- `extended_types.rs:324-336`：`from_json_value` 将 JSON Object 转为 `Struct`，但元素类型硬编码为 `String`
- `entity_def.rs:102`：`a.field_type == b.field_type` 递归触发本不完整比较

**严重性评估**：🟠 高。Struct 类型在当前代码库中可能尚未大规模使用（Phase 3 新增），但一旦投入生产，不完整的 `PartialEq` 将成为静默错误的温床。

---

### 🟠-2 `ExtendedValue::get_type()` 对 Enum/Struct/Array 返回占位类型

**位置**：`extended_types.rs:270-276`
**类别**：类别 2 — 逻辑对物理没兑现

`get_type()` 对三种复杂类型返回的是**丢失信息的占位符**：

```rust
ExtendedValue::Enum(_) => FieldType::Enum { values: vec![] }, // 需要外部提供
ExtendedValue::Array(_) => FieldType::Array {
    element_type: Box::new(FieldType::String), // 默认
    length: None,
},
ExtendedValue::Struct(_) => FieldType::Struct { fields: vec![] }, // 需要外部提供
```

注释承认"需要外部提供"，但 API 签名 `pub fn get_type(&self) -> FieldType` 没有提供任何机制让调用方注入这些外部信息。这导致 `get_type()` 在物理上无法兑现其类型契约。

**实际后果**：
- 对 `ExtendedValue::Decimal { precision: 10, scale: 2, value: "123.45" }`，`get_type()` 返回正确的 `FieldType::Decimal { precision: 10, scale: 2 }`（line 264-269）
- 但对 `ExtendedValue::Array(vec![I64(1), I64(2)])`，返回 `FieldType::Array { element_type: String, length: None }`，元素类型从 `I64` 退化为 `String`
- 对 `ExtendedValue::Enum("vip".to_string())`，返回 `FieldType::Enum { values: vec![] }`，允许的值集合完全丢失

**与 🟠-1 的关联**：如果上游代码用 `get_type()` 做类型匹配或序列化 schema 推断，将产生错误的结构描述。

---

### 🟠-3 `TypeConverter::from_json_value` 默认分支静默降级为 Json

**位置**：`extended_types.rs:343-345`
**类别**：类别 4 — fail-open

```rust
_ => Ok(ExtendedValue::Json(value.clone())),
```

当 JSON 值与目标 `FieldType` 不匹配时（例如 `FieldType::I64` 收到 `serde_json::Value::String("abc")`），转换器不返回错误，而是静默降级为 `ExtendedValue::Json(value)`。

**攻击向量**：
- 调用方请求 `FieldType::Date`，传入 `"2024-13-01"`（非法月份），`parse_date_string` 返回 `Err`，但该 Err 被 `?` 传播到上层
- 但如果调用方请求 `FieldType::I64` 并传入字符串 `"oops"`，返回 `ExtendedValue::Json("oops")`，后续 `to_json_value` 输出仍然是 `"oops"`，数值约束完全失效

**与 schema 的关联**：`entity_def.rs` 中 `validate_fields` 仅检查字段名是否存在，不检查值类型。如果插入路径使用 `TypeConverter` 将用户 JSON 转为 `ExtendedValue`，默认分支的 fail-open 行为将允许类型错误数据进入存储。

---

### 🟠-4 `registry.rs` clear_entities 与 register/remove 操作顺序不一致

**位置**：`registry.rs:55-58`
**类别**：类别 9 — 注释欺骗

```rust
pub fn clear_entities(entity_graph: &DashMap<String, EntityDef>, relation_graph: &RelationGraph) {
    entity_graph.clear();
    relation_graph.clear();
}
```

`register_entity`（line 28-29）和 `remove_entity`（line 50-51）都是 `relation_graph` 先、`entity_graph` 后。但 `clear_entities` 是 `entity_graph` 先、`relation_graph` 后。

注释（line 17-19）声称："操作顺序——先 `entity_graph.insert`（DashMap 原子操作，不会失败），再 `relation_graph.register_entity`。确保 entity_graph 永远先落盘，relation_graph 失败不会导致数据丢失。"

但实际 `register_entity` 代码是 `relation_graph` 先（line 28），`entity_graph` 后（line 29），与注释描述相反。更关键的是 `clear_entities` 采用了与注释描述的 `entity_graph` 先一致的顺序，但与 `register_entity` / `remove_entity` 的实际顺序相反。

**实际影响**：在 `clear_entities` 执行过程中（entity_graph 已清空，relation_graph 尚未清空），如果有并发线程调用 `find_join_path`，可能读到已从 entity_graph 删除但仍在 relation_graph 中的边，产生短暂不一致视图。虽然 `parking_lot::RwLock` 保证 relation_graph 的读写安全，但跨结构的快照一致性未得到保证。

---

## 4. 可以修 (🟡) / 暂不动 (⚪)

### 🟡-1 `days_since_epoch` 死代码

**位置**：`extended_types.rs:70-77`
**类别**：类别 11 — 死代码带 bug

```rust
fn days_since_epoch(year: i32, month: u32, day: u32) -> i32 {
    let date = match chrono::NaiveDate::from_ymd_opt(year, month, day) {
        Some(d) => d,
        None => return 0,
    };
    let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    (date - epoch).num_days() as i32
}
```

全代码库搜索显示 `days_since_epoch` 仅出现在 `extended_types.rs:66-67`（变量名 `days_since_epoch`，非函数调用）和 `sql_compat/date_functions.rs:94`（同名变量，不同模块）。该函数为 `fn` 私有，没有任何调用点。当前 `ExtendedValue::date()`（line 61-68）使用内联 chrono 计算，未调用此函数。

**潜在风险**：如果未来维护者看到 `days_since_epoch` 函数并复用，可能忽略注释中提到的"原 days/365 手算"已被修复的事实，重新引入旧算法。建议删除或标注 `#[allow(dead_code)]` 并添加 `// 已废弃：date()` 已内联实现。

---

### 🟡-2 `validate_fields` 接受 `&[String]` 产生不必要的分配

**位置**：`entity_def.rs:73-80`
**类别**：类别 12 — 资源/缓存生命周期

```rust
pub fn validate_fields(&self, fields: &[String]) -> crate::error::PksResult<()> {
    for f in fields {
        if self.find_field(f).is_none() {
            return Err(crate::error::PksError::FieldNotFound(f.clone()));
        }
    }
    Ok(())
}
```

调用方通常拥有 `Vec<String>` 或 `&[&str]`。如果调用方是 `Vec<String>`，需要先 `iter().map(|s| s.as_str()).collect::<Vec<&str>>()` 再传 `&[String]`，或直接传 `&[String]` 导致借态转换。更符合 Rust 习惯的签名是 `validate_fields(&self, fields: &[impl AsRef<str>])` 或提供两个重载（`&[String]` 和 `&[&str]`）。

**影响**：当前代码库中未发现大规模调用，性能影响极小。但在高频插入路径上，不必要的分配可能累积。

---

### ⚪-1 `entity_persist_bug_verification_tests.rs` 跨模块测试

**位置**：`entity_persist_bug_verification_tests.rs:14-16`
**类别**：类别 1 — 建好但没接线（跨模块视角）

该文件测试 `engine::entity_persist::*` 函数（`save_entity_graph`、`load_entity_graph`、`delete_entity_schema`、`clear_entity_schemas`），这些函数位于 `engine/` 子模块而非 `entity/` 模块。从 `entity/` 模块视角看，这是**对外部模块的直接依赖**，测试本应放在 `engine/` 测试目录或 `tests/` 集成测试中。

当前代码能编译是因为 `entity/` 的 Cargo 可见性包含了 `engine`（同 crate），但从架构职责上看，`entity_persist` 的路径遍历、原子写入、并发安全应属于 `engine` 模块审计范围。`entity/` 模块对该文件只有"宿主"关系，没有"所属"关系。

**建议**：保留在 `entity/` 不影响功能，但后续 `engine/` 模块审计时应将其纳入归属审查。

---

## 5. 系统性观察(上帝视角)

### 5.1 类型系统的不完整三角

`entity/` 模块的扩展类型系统存在一个不完整三角：

1. `FieldType` 枚举定义了 `Decimal { precision, scale }`、`Enum { values }`、`Array { element_type, length }`、`Struct { fields }` 四个带参变体
2. `ExtendedValue` 枚举完整承载了这些变体的运行时值
3. 但 `FieldType::PartialEq` 对 `Struct` 做了不完整的手动实现（🟠-1），`ExtendedValue::get_type()` 对 `Enum`/`Struct`/`Array` 返回占位符（🟠-2）

这导致**类型信息在三个位置（定义 → 运行时 → 反射）之间不闭环**。任何需要 `type_of(value) == type_of(schema_field)` 的路径都会失败。

### 5.2 测试架构的"双轨制"风险

`entity/` 存在两类测试风格：
- **覆盖率驱动**：`entity_boundary_tests.rs`、`entity_field_tests.rs`、`entity_relation_tests.rs` — 使用 `rstest`、`proptest`，命名规范，AAA 三段式
- **Bug 猎杀**：`entity_graph_bug_verification_tests.rs`、`entity_persist_bug_verification_tests.rs` — 使用 `bug_hunt_*` 命名，攻击者视角，但部分测试使用 `println!` 而非 `assert!` 报告问题（如 `graph_bug_verification_tests.rs:144-151` 的 `if hops.len() > 1 { println!(...) }`）

`println!` 在 `cargo test` 中默认不显示，导致这些"Bug 发现"实际上被静默吞掉。测试代码中的 BUG 报告不会触发 CI 失败，也不会被开发者看到。

### 5.3 并发模型的清晰度

`registry.rs` + `graph.rs` 的并发模型是清晰的：`DashMap` 处理 entity_graph 的并发读写，`parking_lot::RwLock` 处理 relation_graph 的并发读写。两者互不干扰，但跨结构的一致性（如 `register_entity` 的 relation_graph 先 + entity_graph 后）在并发场景下缺乏全局屏障。

当前 `register_entity` 的注释声称"DashMap 原子操作，不会失败"，这是正确的（`DashMap::insert` 是原子的）。但 relation_graph 的 `register_entity`（line 51-63）在 `adjacency.write()` 下操作，如果同一张表并发注册两次，后写会覆盖先写，这与 `entity_graph.insert` 的后写覆盖语义一致，但 relation_graph 的旧边在被覆盖前有一瞬间同时存在于新旧两条边，可能被并发 BFS 读取到。

### 5.4 安全边界

`entity_persist_bug_verification_tests.rs` 中测试了路径遍历、空字节注入、绝对路径攻击，但 `entity/` 生产代码本身不直接进行文件 I/O。真正的持久化逻辑在 `engine/entity_persist.rs`。从 `entity/` 视角看，schema 序列化（`schema.rs`）只负责 byte-level 编码，不涉及路径处理。因此 `entity/` 模块本身**没有注入面漏洞**，但作为 schema 数据源，它向 `engine/` 提供的数据如果包含恶意表名，依赖 `engine/` 的路径消毒能力。

---

## 6. 优先级矩阵

| ID | 发现 | 类别 | 位置 | 严重性 | 修复优先级 | 预计工作量 |
|----|------|------|------|--------|------------|------------|
| 🔴-1 | `mod.rs` 未声明测试模块 | 类别 1 | `mod.rs:33-46` | 🔴 高 | P0 — 立即修复 | 2 分钟 |
| 🟠-1 | `FieldType::Struct` PartialEq 不完整 | 类别 9/4 | `field.rs:96-103` | 🟠 中高 | P1 — 本迭代修复 | 30 分钟 |
| 🟠-2 | `ExtendedValue::get_type()` 信息丢失 | 类别 2 | `extended_types.rs:270-276` | 🟠 中高 | P1 — 本迭代修复 | 1 小时 |
| 🟠-3 | `TypeConverter` 默认分支 fail-open | 类别 4 | `extended_types.rs:343-345` | 🟠 中 | P1 — 本迭代修复 | 20 分钟 |
| 🟠-4 | `clear_entities` 操作顺序不一致 | 类别 9 | `registry.rs:55-58` | 🟠 中 | P1 — 本迭代修复 | 10 分钟 |
| 🟡-1 | `days_since_epoch` 死代码 | 类别 11 | `extended_types.rs:70-77` | 🟡 低 | P2 — 下迭代清理 | 5 分钟 |
| 🟡-2 | `validate_fields` 参数不灵活 | 类别 12 | `entity_def.rs:73-80` | 🟡 低 | P2 — 下迭代优化 | 15 分钟 |
| ⚪-1 | `entity_persist_bug_verification_tests` 归属 | 类别 1 | `entity_persist_bug_verification_tests.rs:14-16` | ⚪ 信息 | P3 — 记录待 `engine/` 审计时复核 | 0 |

---

## 附：反证尝试记录

### 反证 1：`mod.rs` 未声明模块是否可能通过 `mod.rs` 之外的方式被编译？

**尝试**：检查 `Cargo.toml` `[[test]]` 配置、`lib.rs` / `main.rs` 的 `mod entity;` 声明、以及 `cargo test --tests` 是否会递归发现子目录 `.rs` 文件。

**结果**：Rust 模块系统要求父模块 `mod.rs` 显式声明子模块。`cargo test` 不递归扫描子目录作为独立测试 crate（除非在 `Cargo.toml` 中配置 `[[test]]`，但本项目 `entity/` 目录下无 `Cargo.toml`）。`entity_graph_boundary_tests.rs` 和 `entity_comprehensive_execution_tests.rs` 确实不会被编译。反证失败，🔴-1 成立。

### 反证 2：`FieldType::Struct` PartialEq 不完整是否已有调用方触发过不一致？

**尝试**：全局搜索 `assert_eq!.*FieldType.*Struct`、`==.*FieldType::Struct`、`ne.*FieldType::Struct`。

**结果**：未找到任何直接比较 `FieldType::Struct` 的测试或生产代码。当前代码库中 `Struct` 类型的使用仅限于 `from_json_value` 的构造路径（`extended_types.rs:331-336`），尚未有路径将构造后的 `Struct` 做相等性比较。因此当前**无已知触发点**，但风险在于未来代码增长后，开发者可能假设 `PartialEq` 是完整的。

### 反证 3：`clear_entities` 顺序不一致是否在单线程下也造成问题？

**尝试**：在单线程测试中调用 `clear_entities` 后立即 `find_join_path`，验证是否出现 panic 或错误。

**结果**：单线程下无问题，因为 `clear()` 操作本身是原子的，且 `entity_graph.clear()` 和 `relation_graph.clear()` 之间不会有并发读取。问题仅在**并发场景**下可能暴露（见 5.3 系统性观察）。反证部分成立，🟠-4 降级为"应该修"而非"必须修"。

### 反证 4：`is_valid_decimal` 状态机是否接受非法输入？

**尝试**：手动追踪 `is_valid_decimal("+." , 2)` 的执行路径。

**结果**：
- `bytes = [b'+', b'.']`
- `i=0`, `bytes[0]==b'+'` → `i=1`
- `int_start=1`, `bytes[1]==b'.'` 不是数字 → `i == int_start` (1==1) → `return false`

正确拒绝。再追踪 `is_valid_decimal("-0", 2)`：
- `bytes = [b'-', b'0']`
- `i=0`, `bytes[0]==b'-'` → `i=1`
- `int_start=1`, `bytes[1]==b'0'` 是数字 → `i=2`
- `i == bytes.len()` → `return true`

合法。状态机实现正确。

---

**报告结束。**