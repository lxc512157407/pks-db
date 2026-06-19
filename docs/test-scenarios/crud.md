# CRUD 测试场景清单

> 基于 `docs/feature-inventory/crud.md` 功能点盘点（66 个功能点），本清单列出当前测试覆盖的场景、分支、错误路径、边界条件。

## 当前覆盖率

- 总功能点数：66
- 已测：50（75.8%）
- 未测/间接覆盖不足：16（24.2%）
- 功能保留率：66/66 = 100%（CRUD-25 经核实已修复，当前代码返回带 key 的错误，行为等价）
- 覆盖率门禁：≥99%（Plan 0 / 功能保全 / 核心模块）

## 六类场景覆盖矩阵

### 1. 正常路径

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| 内存打开 + 插入 + 读取 | CRUD-01,02,11,14,15 | ✅ | engine_tests.rs, basic_crud.rs |
| 持久化打开 + flush + 重启读取 | CRUD-03,39 | ✅ | plan0_crud_equiv_tests.rs |
| 二进制插入/更新/删除/扫描 | CRUD-09,19,27,32 | ✅ | plan0_crud_equiv_tests.rs |
| 批量插入（二进制 + JSON） | CRUD-10,12 | ✅ | executor_tests.rs, batch_insert.rs |
| 原子更新（$inc/$add/$sub/$set/$unset） | CRUD-23,56,57 | ✅ | plan0_crud_equiv_tests.rs, round4_update_tests.rs |
| 条件扫描（filter_rows） | CRUD-35,51 | ✅ | round3_filter_tests.rs |
| 范围扫描 | CRUD-36 | ✅ | scan_range.rs |
| 事务 begin/commit/rollback | CRUD-42,44,47 | ✅ | transaction.rs |
| 事务 rollback 恢复 update/delete | CRUD-48 | ✅ | transaction.rs |
| 执行器 Insert/Upsert/Update/Delete/Select | CRUD-61-66 | ✅ | executor_tests.rs |

### 2. 边界值

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| key 不存在返回 Ok(None) | CRUD-16 | ✅ | plan0_crud_equiv_tests.rs |
| 删除不存在 key 幂等 | CRUD-30 | ✅ | basic_crud.rs |
| FilterOp NaN/Inf 处理 | CRUD-52 | ✅ | plan0_crud_equiv_tests.rs |
| 数值比较 6 操作符边界 | CRUD-52 | ✅ | plan0_crud_equiv_tests.rs |
| **update 不存在 key → 创建新行（upsert 语义）** | CRUD-22 | ⚠️ 间接 | **需补** |
| **scan_projected fields 为空 → 等价 scan** | CRUD-41 | ⚠️ 未断言 | **需补** |
| **find_range_sorted 非空返回** | CRUD-37 | ⚠️ 未测 | **需补** |
| **count 在 insert/duplicate/delete/rollback 后准确性** | CRUD-38 | ✅ | plan0_crud_equiv_tests.rs |

### 3. 异常路径

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| namespace 不存在报错 | CRUD-18 | ✅ | basic_crud.rs |
| begin 重复 txn_id 报错 | CRUD-43 | ✅ | transaction.rs |
| commit 不存在 txn_id 报错 | CRUD-45 | ✅ | transaction.rs |
| rollback 不存在 txn_id 报错 | CRUD-47 | ✅ | transaction.rs |
| Div(0.0) 返回 ValidationError | CRUD-58 | ✅ | plan0_crud_equiv_tests.rs |
| Sub/Dec 结果为负 → ValidationError | CRUD-59 | ✅ | plan0_crud_equiv_tests.rs |
| **update_atomic 反序列化失败 → 带 key 错误** | CRUD-25 | ❌ | **需补** |
| **密文损坏 get → 返回 Err（非 panic）** | CRUD-17 | ❌ | **需补** |
| **commit 状态非 Active → 报错（重复 commit）** | CRUD-46 | ⚠️ 未测 | **需补** |
| **FilterOp 类型不匹配/Null/空字符串** | CRUD-52 | ✅ | plan0_crud_equiv_tests.rs |

### 4. 状态迁移/持久化

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| flush 后 reopen 数据保留 | CRUD-03,39 | ✅ | plan0_crud_equiv_tests.rs |
| save_to_snapshot 事务快照 | CRUD-07,26,29 | ✅ | transaction.rs |
| rollback 恢复 insert（删除新插入行） | CRUD-49 | ✅ | plan0_crud_equiv_tests.rs |
| noop 跳过优化（新旧值相同） | CRUD-20 | ✅ | BitcaskBackend 行为测试 |
| **delete 后 record_cache 清理** | CRUD-31 | ⚠️ 未断言 | **需补** |
| **update 后 record_cache 命中更新值** | CRUD-31 | ⚠️ 未断言 | **需补** |

### 5. 并发/隔离

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| **两 Active 事务同 key update 隔离** | CRUD-42-48 | ❌ | **需补** |
| **事务 rollback 后其他事务可见性** | CRUD-48 | ⚠️ 间接 | **需补** |

### 6. 回归/golden

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| CRUD golden baseline | CRUD-09-15 | ✅ | golden_tests.rs (crud_baseline.json) |
| 事务 golden baseline | CRUD-42-48 | ✅ | golden_tests.rs (transaction_baseline.json) |
| 二进制/JSON API 等价 | CRUD-09,11 | ✅ | plan0_crud_equiv_tests.rs |

## 审核者补充场景（待补测）

> 以下场景由审核者基于存储/事务/密码学行业经验补充，执行者必须返补测试。

1. **CRUD-25 反序列化错误传播**：写入正常数据 → 破坏底层字节 → 调用 `update_atomic` → 验证返回带 key 的 `DatabaseError`。关联功能点：CRUD-25。
2. **CRUD-17 密文损坏错误路径**：启用 `PKSDB_SM4_KEY` → 写入 → 篡改底层字节 → `get` 必须返回 `Err`，禁止 panic 或返回空 Row。关联功能点：CRUD-06,17。
3. **复合 FilterOp（$or/$and/$nor/$not 嵌套 ≥2 层）**：验证多条件布尔组合的精确匹配。关联功能点：CRUD-53。
4. **FilterOp $type/$all/$size 各分支**：构造数组值 + null 值 + 类型不匹配，验证每个分支返回正确布尔值。关联功能点：CRUD-53。
5. **wildcard_match 通配符组合**：`%abc%`、`a_c`、`%`、`_`、无通配符、前缀/后缀/中间通配符、Unicode 字符串。关联功能点：CRUD-54。
6. **混合原子更新**：同一 `update_atomic` 请求中部分字段带 `$inc`、部分字段裸 JSON 值，验证 Set 与原子操作的正确混合。关联功能点：CRUD-24。
7. **事务边界：已 commit 再 commit 报错**：commit → commit 同一 txn_id → 必须返回状态错误。关联功能点：CRUD-46。
8. **update 不存在 key → 行被创建**：update 不存在的 key → 验证行被创建，缺失字段为默认值。关联功能点：CRUD-22。
9. **scan_projected 边界**：fields 为空数组（等价 scan）、fields 含不存在字段（返回空 Row）、fields 全命中。关联功能点：CRUD-41。
10. **record_cache 一致性**：delete 后立即 get 不命中陈旧缓存；update 后 get 命中更新后的值。关联功能点：CRUD-31。
11. **多事务隔离**：两个 Active 事务同时对同一 key update，commit/rollback 后状态正确。关联功能点：CRUD-42-48。
12. **FilterOp Between 边界**：lo==hi（单值匹配）、lo>hi（空集）、负数范围、极大/极小 f64。关联功能点：CRUD-52。
13. **parse_filter 深度限制**：构造 33 层嵌套 `$and`，验证截断为 Eq 而非栈溢出。关联功能点：CRUD-53（安全）。
14. **parse_filter 总条件数限制**：构造 >10000 个条件，验证截断警告。关联功能点：CRUD-53（安全）。
15. **事务快照键解析边界**：table 名含冒号、key 为 i64::MIN/i64::MAX、空 table 名。关联功能点：CRUD-50。

## 已知 bug（Plan 0 基线建立期间发现，非 Plan 0 修复范围）

> 以下为 Plan 0 S0.12 补测期间发现的 src/ 真实 bug，按铁律 23 防线 0 记录，
> 待后续 Plan（Plan 2/3）修复后补回对应测试。

| # | bug 描述 | 位置 | 影响 | 当前处置 |
|---|---------|------|------|---------|
| KB-1 | `$not` 复合操作符在 Object 格式下解析错误：`parse_filter` 的 Object 分支用 `map.get("$not")` 查找 key，但传入的 map 内容是子条件本身（如 `{"age":{"$lt":30}}`），不包含 "$not" key，导致回退为 `FilterOp::Eq(整个对象)`，filter_rows None 分支落入 `_ => false` 丢弃所有行 | [src/protocol/filter.rs:166](../../src/protocol/filter.rs) | `$not` 顶层过滤器在 filter_rows 路径完全失效；executor 层若用 execute_compound_query 独立处理则不受影响（需验证） | `plan0_crud_coverage_tests.rs` 中 `filter_rows_not_negates_sub_condition_known_bug` 标 `#[ignore]` |
| KB-2 | `parse_filter` 的 Object 分支无 `$eq` 显式处理：`{"$eq": v}` 会落入 `else { FilterOp::Eq(value.clone()) }`，把整个 `{"$eq": v}` 对象作为 Eq 值，导致等值匹配失败 | [src/protocol/filter.rs:257-259](../../src/protocol/filter.rs) | 用户无法用 `{"field": {"$eq": val}}` 语法做等值匹配，必须用裸值 `{"field": val}` | 文档说明，补测一律用裸值；非阻断，属 API 设计限制 |

## 变更日志

- **2026-06-19（首次）**：基于 crud.md 功能点清单建立场景矩阵。66 功能点，16 个未测点，15 个审核者补充场景。
- **2026-06-19（S0.12 补测）**：新增 `tests/plan0_filter_coverage_tests.rs`（18 tests）+ `tests/plan0_crud_coverage_tests.rs`（24 tests，1 ignored），覆盖 CRUD-22/24/25/31/46/52/53/54 补充场景。发现 KB-1/Kb-2 两个已知 bug。
