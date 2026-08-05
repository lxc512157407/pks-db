# 11-entity 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/entity/`（8 编译文件 / ~1100 行 + 1 孤儿文件 cov_r7_entity.rs）
> 审计方法：Explore 子代理逐文件全覆盖 + 主审计人对所有 🟠/🔴 候选亲自 Read 核验（遵循「先验证再断言」）

---

## 范围 / 基线

实体定义与关系图模块：
- **entity_def.rs**：EntityDef 结构（表名、字段、关系、主键）
- **field.rs**：FieldType 枚举 + FieldDef（含 max_length 等）
- **relation.rs**：RelationDef / AccessLevel / NamespaceMode（纯数据类型）
- **schema.rs**：serialize_entity / deserialize_entity（pks_codec 委托）
- **graph.rs**：RelationGraph + JOIN 路径搜索（BFS find_join_path / find_path）
- **registry.rs**：实例级 API（register_entity / get_entity / remove_entity），DashMap-based
- **extended_types.rs**：ExtendedValue 枚举（I64/F64/String/Bool/Date/Timestamp/Decimal/Array/Struct/Serial/Bytes/Json）+ TypeConverter（from_json_value/to_json_value）
- **mod.rs**：re-exports

---

## 保留勿动（已验证正确 / 已有防御）

| 类别 | 位置 | 说明 | 验证 |
|---|---|---|---|
| 实例级注册表（非全局） | registry.rs:1-7 | 删除全局 ENTITY_GRAPH，所有函数接收 `&DashMap` 参数（Plan4 P4.R1） | Read 确认 |
| B86 操作顺序 | registry.rs:25-31 | 先 entity_graph.insert（原子）再 relation_graph.register，entity_graph 数据先安全 | Read 确认 |
| 表名路径遍历校验 | engine/mod.rs:281（调用方） | validate_table_name 在 register_entity 前拦截 `../` | Read 确认 |
| get_entity 返回 Ref（提示释放） | registry.rs:34-43 | 文档提示尽快释放读锁避免死锁 | Read 确认 |
| schema.rs 无文件 IO | schema.rs 全文 | 只返回 bytes，实际持久化在 engine/entity_persist.rs（scope 外） | Read 确认 |
| relation.rs 纯数据类型 | relation.rs 全文 | 无 IO/panic/unsafe/cast | Read 确认 |
| graph.rs adjacency schema-bound | graph.rs | 随 schema clear/remove_table 管理，无硬上限但非无界 | Read 确认 |
| field.rs max_length 生产使用 | field.rs | datafusion/mapping_engine.rs 引用（LengthTruncation） | grep 确认 |
| mod.rs 纯 re-export | mod.rs | 无逻辑 | Read 确认 |

---

## 🟠 应当修复（Should-Fix）

### 🟠-1：register_entity 双结构非原子更新 — 并发 DDL 下 schema/JOIN 图分歧

**位置**：`registry.rs:27-31`

**代码**（Read 核验）：
```rust
pub fn register_entity(
    entity_graph: &DashMap<String, EntityDef>,
    relation_graph: &RelationGraph,
    def: EntityDef,
) {
    let table_name = def.table_name.clone();
    entity_graph.insert(table_name.clone(), def);          // line 27 — DashMap 原子
    if let Some(d) = entity_graph.get(&table_name) {        // line 29 — 重新 get
        relation_graph.register_entity(&d);                 // line 30 — 更新关系图
    }
    // line 31: if get returns None → relation_graph 静默跳过
}
```

**危害链**：
1. `entity_graph` 是 `Arc<DashMap<String, EntityDef>>`（engine/mod.rs:35），`relation_graph` 是 `Arc<RelationGraph>`（line 38）—— 两个独立结构，无协调锁
2. `create_table`（engine/mod.rs:277）签名为 `&self`（非 `&mut self`），依赖内部可变性 → **多线程可并发调用 DDL**
3. 线程 A 调用 `register_entity(table_X)`：insert 成功（line 27）→ 被调度挂起
4. 线程 B 并发调用 `remove_entity(table_X)`（registry.rs:46-53）：entity_graph.remove + relation_graph.remove_table
5. 线程 A 恢复：`entity_graph.get(table_X)` 返回 None → `relation_graph.register_entity` **静默跳过**
6. **结果**：entity_graph 有 table_X，relation_graph 无 → JOIN 路径搜索失败（graph.rs find_join_path 找不到 table_X 的边）→ 查询返回错误结果集或 JOIN 静默不生效

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| DDL 可能被外部串行化（如 engine 层有 DDL 锁） | ❌ grep `ddl_lock`/`schema_lock`/DDL serialization 在 engine/mod.rs 零命中；create_table/drop_table 无互斥锁 | 反证失败 |
| remove_entity 可能也先 remove relation_graph 再 remove entity_graph | ❌ registry.rs:51-52 先 entity_graph.remove 再 relation_graph.remove_table（反序不帮助） | 反证失败 |
| get 返回 None 时应报错而非静默跳过 | ❌ 当前 `if let Some` 无 else 分支 → 静默 | 确认 bug |
| 并发 DDL 不现实（DDL 低频） | ⚠️ 缓解——单线程操作无此问题；但嵌入式数据库被多线程使用时 DDL 可并发 | 降级但非消解 |

**修复方案**：
```rust
// 方案 A（推荐）：先 clone def，避免 get 回查
let table_name = def.table_name.clone();
relation_graph.register_entity(&def);  // 先更新关系图（用 owned def）
entity_graph.insert(table_name, def);  // 再插入 entity_graph
// 注：反序后 remove_entity 的窗口变为"entity_graph 有但 relation_graph 无"，
//     但 remove_entity 也是先 entity_graph.remove，一致性更好

// 方案 B：加 schema 级 RwLock 串行化所有 DDL
```

---

### 🟠-2：extended_types.rs 日期数学完全错误 — 30 天月 + 无闰年

**位置**：`extended_types.rs:171-179`（to_display_string Date 分支）、`extended_types.rs:84`（days_since_epoch）、`extended_types.rs:362-367`（to_json_value Date 分支）

**代码**（Read 核验）：
```rust
// to_display_string Date 分支 (line 171-179)
ExtendedValue::Date(days) => {
    let year = 1970 + (days / 365);
    format!("{}-{:02}-{:02}", year, (days % 365 / 30) + 1, (days % 30) + 1)
}

// days_since_epoch (line 84)
(y * 365 + m * 30 + d) as i32
```

**危害**：
1. 假设每年 365 天（无闰年）+ 每月 30 天 → `1973-01-01`（1095 天）计算为 year=1973, month=1, day=1 ✓，但 `1970-03-01`（59 天）计算为 month=2, day=30 → `1970-02-30`（不存在的日期）
2. 闰年完全忽略：2024-02-29 无法表示；2020/2024 的 366 天导致偏移
3. `to_display_string`（line 171-179）和 `to_json_value`（line 362-367）**两条独立路径都有同样的错误数学**——日期往返（date→days→date）对大多数输入是错的
4. `days_since_epoch`（line 84）`as i32` 截断：`y*365` 对 |year-1970|>~5.9M 溢出 i32（理论问题）

**可达性**：`date()` 构造函数（line 61-74）接受用户输入的 year/month/day → `days_since_epoch` → 存储。`to_display_string` 和 `to_json_value` 在读取路径调用。**生产可达**（ExtendedValue 用于存储扩展类型列值）。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| Date 类型可能不用于生产存储 | ❓ 需核验——extended_types 是 [Full] 声明，Date 是 FieldType::Date 的值载体 | 待核验 |
| 可能只用于显示不用于计算 | ⚠️ 但 to_json_value（line 362-367）是序列化路径，错误日期会被持久化 | 缓解不足 |

**修复**：使用 `chrono` 或手写正确的格里高利历转换。

---

### 🟠-3：extended_types.rs is_valid_decimal 接受非法格式

**位置**：`extended_types.rs:122-137`

**危害**：`is_valid_decimal` 接受：
- 空字符串 `""`（line 130 循环不执行 → 通过）
- 仅 `"."`（line 130 通过）
- `"1-2"`（`-` 在数字中间，line 126 的 `-` 检查未限定位置）
- `"--"`、`"-"`（单/多减号通过）
- 不强制整数位数 ≤ precision - scale

**可达性**：`date()`（line 61）和 decimal 构造在生产 TypeConverter::from_json_value（line 303+）中调用。若用户 JSON 含 `"--"` 作为 decimal 字段值，会被接受为合法 → 存储无效数据。

**修复**：用正则或状态机重写，强制 `[+-]?\d+(\.\d+)?` 且整数位数 ≤ precision-scale。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：to_display_string 负时间戳 panic（latent）
`extended_types.rs:181-190`：`UNIX_EPOCH + Duration::from_secs(*secs as u64)` 对负 secs（i64→u64 wrap 为巨大值）溢出 panic。`impl Display`（line 269）调用 `to_display_string`。但 **Display 在生产中从未被调用**（grep 确认生产序列化走 `to_json_value` line 356）→ latent。若未来代码格式化 ExtendedValue 则触发。

### 🟡-2：graph.rs 两处 .expect（低危，不变量保证）
`graph.rs:174`（`p.last().expect("路径至少含一跳")`）、`graph.rs:211`（`path.last().expect("enqueued paths are non-empty")`）。由 append_hop/enqueue 构造保证非空，但 defense-in-depth 建议改 `unwrap_or(&default)`。

### 🟡-3：get_type 返回空/有损类型元数据
`extended_types.rs:241-266`：`get_type` 对 Array 返回 `element_type: Box::new(String)`（占位）、Struct 返回 `fields: vec![]`（空）、Enum 返回 `values: vec![]`（空）。注释说「需要外部提供」但无机制 → 误导调用方。

### 🟡-4：cov_r7_entity.rs 孤儿文件
未在任何 mod 声明中（grep `cov_r7` 全仓零 mod 声明），是 coverage 测试残留。含 `#[test]` 函数但永不编译。**删除或迁移到 `#[cfg(test)]`**。注意：`src/entity/` 和 `src/storage/` 各有一份 `cov_r7_entity.rs`（同名），后者同样是孤儿。

### 🟡-5：entity_def.rs validate_fields 死代码
`entity_def.rs:73`：`validate_fields` 仅被测试调用（entity_boundary_tests / round32_schema_boundary_tests），无生产调用方。

### 🟡-6：field.rs Struct 分支浅比较
`field.rs:96-103`：`PartialEq` for FieldType 的 Struct 分支只比较 len+name+field_type（非递归），文档标注「简化比较」。可能意外调用方。

### ⚪-1：timestamp_now 死代码
`extended_types.rs:88`：仅测试引用，无生产调用。

### ⚪-2：extended_types.rs 整体复杂度
ExtendedValue 有 12 个变体 + TypeConverter + Display + to_json_value + get_type，单文件 ~450 行。功能正确但密集，建议拆分（数值/时间/容器）。

---

## 系统性观察

### 观察 S-1：双结构非原子更新模式（registry.rs 🟠-1）

registry.rs 的 `entity_graph`（DashMap）+ `relation_graph`（RwLock）是两个独立并发结构，无协调锁。这与 04-distributed 报告中发现的「跨结构原子性」问题同源。pks-db 的并发模型依赖单结构内部锁（DashMap shard lock / RwLock），但跨结构一致性无保证。建议引入 schema-level 锁或版本号 fencing（类似 concurrency-fixes 中的 generation fencing）。

### 观察 S-2：日期/时间处理不应手写

extended_types.rs 的日期数学（🟠-2）是经典的「手写日期逻辑」反模式。闰年、月份天数、时区是出了名的容易出错。repo 已有依赖可在其他模块使用——不应在 entity 层手写 30 天月。这与 crypto 模块「不应手写密码学」同理。

### 观察 S-3：cov_r7 测试残留文件

`cov_r7_entity.rs` 在 `src/entity/` 和 `src/storage/` 各一份，均为孤儿（未声明 mod）。这些是 coverage round 7 的测试残留，占据磁盘空间但不编译。repo 有多个类似的 round*_*.rs 文件——建议批量清理。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🟠-1 | schema/JOIN 分歧（并发 DDL） | relation_graph 静默跳过 | 低（反序 insert/register） | **P1** |
| 🟠-2 | 日期数学错误 | Date 往返错误 + 无效日期 | 中（引入 chrono） | **P1** |
| 🟠-3 | decimal 接受非法格式 | 存储无效数据 | 低（重写校验） | **P2** |
| 🟡-1 | 负时间戳 panic（latent） | Display 未调用 | 低 | P3 |
| 🟡-2 | graph.rs .expect | 不变量保证 | 低 | P4 |
| 🟡-3 | get_type 空元数据 | 误导调用方 | 中 | P3 |
| 🟡-4 | cov_r7 孤儿文件 | 磁盘垃圾 | 低（删除） | P4 |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🟠-1 | DDL 可能被 engine 层串行化 | ❌ 无 ddl_lock/schema_lock，create_table 是 &self |
| 🟠-1 | remove_entity 反序可能帮助 | ❌ registry.rs:51-52 先 entity_graph.remove |
| 🟠-1 | get None 时应报错 | ❌ 无 else 分支，静默跳过 |
| 🟠-2 | Date 可能不用于生产存储 | ⚠️ 待核验，但 to_json_value 持久化路径有同样错误 |
| 🟠-3 | 校验可能在调用方补充 | ❓ 需核验 TypeConverter 调用方 |
| 🟡-1 | Display 可能生产调用 | ❌ grep 确认生产走 to_json_value |

---

## 验证门

本报告每个 🟠 均经主审计人 Read + grep 双重核验：
- [x] 🟠-1 registry.rs:27-31 → Read 确认 insert+get 非原子；engine/mod.rs:35 确认 Arc<DashMap>；create_table:277 确认 &self 无 DDL 锁；grep ddl_lock 零命中
- [x] 🟠-1 生产调用方 → executor/backup_helpers.rs:203 + engine/mod.rs:305 确认
- [x] 🟠-2 extended_types.rs:171-179 + 84 + 362-367 → Read 确认 30 天月无闰年
- [x] 🟠-3 extended_types.rs:122-137 → Read 确认空串/`.`/`-` 中间位置通过
- [x] 🟡-1 extended_types.rs:181-190 + Display(269) → Read 确认 as u64 负 wrap；grep 确认 Display 生产零调用
- [x] 🟡-4 cov_r7_entity.rs → grep `cov_r7` mod 声明零命中；ls 确认 src/entity/ 和 src/storage/ 各一份

**子代理覆盖范围**：全部 9 文件逐行读取。主审计人额外核验：registry.rs 全文、extended_types.rs:165-205 + 356-372、engine/mod.rs:277-319 + 35-38、grep register_entity/crate::monitoring/ddl_lock。

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🟠-1 | 🟠 | **已修复** | `registry.rs:25-29` 改为 `relation_graph.register_entity(&def)` 先于 `entity_graph.insert`；`remove_entity`（:49-52）同序 |
| 🟠-2 | 🟠 | **已修复** | `extended_types.rs:166-171` 改用 `chrono::NaiveDate::from_ymd_opt(1970,1,1)` + `chrono::Duration::days(*days as i64)` |
| 🟠-3 | 🟠 | **已修复** | `extended_types.rs:114-132` 字节级状态机拒非法 decimal 格式 |
| 🟡-1 | 🟡 | **仍存在** | `extended_types.rs:172-176` `Duration::from_secs(*secs as u64)` 对负 `i64` 仍 wrap → panic |
| 🟡-4 | 🟡 | **仍存在** | `src/entity/cov_r7_entity.rs` 7438B 孤儿文件，mod.rs 未声明，grep `cov_r7` 全仓零引用 |

**结论**：3/5 🟠 已修复；🟡-1 负时间戳 panic、🟡-4 孤儿文件待处理。修复提交 `98449296`。
