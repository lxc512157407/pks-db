# pks-db 开发状态总览

## 一、已完成工作

### 1. Bitcask 引擎模块化重构

**目标**：将原 2218 行的 `engine.rs` 按功能拆分为多个子模块，确保文件 ≤ 300 行，函数 ≤ 30 行

**重构结果**：

| 模块 | 行数 | 职责 |
|------|------|------|
| `engine/mod.rs` | 234 | 核心结构体和通用方法 |
| `engine/error.rs` | 38 | 错误类型定义 |
| `engine/namespace.rs` | 45 | 命名空间运行时状态 |
| `engine/namespace_mgmt.rs` | 107 | 命名空间管理 |
| `engine/open.rs` | 54 | 数据库打开方法 |
| `engine/insert.rs` | 169 | 写入操作 |
| `engine/get.rs` | 98 | 查询操作 |
| `engine/delete.rs` | 20 | 删除操作 |
| `engine/scan.rs` | 185 | 扫描操作 |
| `engine/direct_scan.rs` | 244 | DirectIndex 扫描 |
| `engine/direct_scan_raw.rs` | 140 | DirectIndex 原始扫描 |
| `engine/fidx_worker.rs` | 51 | 字段索引异步工作线程 |

**关键改进**：
- 消除大型单体文件，提升代码可维护性
- 每个模块职责单一，便于单元测试和代码审查
- 符合项目代码规范（文件 ≤ 300 行，函数 ≤ 30 行）
- 保留所有原有功能和性能特性

**测试覆盖**：代码通过 `cargo check` 编译检查

---

### 2. 异步化改造（高并发支持）

**目标**：所有查询支持异步执行，不阻塞 tokio 运行时

**实现方案**：
- 存储层是同步的（mmap + 原子操作），通过 `tokio::task::spawn_blocking` 卸载到阻塞线程池
- tokio 从可选依赖改为必选依赖

**新增 API**（[engine.rs](file:///f:/datachain/pks-db/src/engine.rs)）：

```rust
// 单条异步查询
pub async fn execute_async(&self, request: DsqpRequest) -> PksResult<DsqpResponse>

// 批量并行查询（JoinSet 真并行）
pub async fn execute_batch_async(&self, requests: Vec<DsqpRequest>) -> Vec<DsqpResponse>

// 异步事务
pub async fn execute_batch_transaction_async(&self, batch: DsqpBatchTransaction) -> PksResult<Vec<DsqpResponse>>
```

**测试覆盖**：
- `test_execute_async` — 异步插入 + 异步查询验证
- `test_execute_batch_async` — 3 条插入并行执行，全部成功

---

### 2. 多跳 JOIN 支持

**目标**：支持 users → orders → products 的链式关联查询

**实现方案**（[executor.rs](file:///f:/datachain/pks-db/src/executor.rs)）：
- 移除之前的单跳限制（`path.len() != 1` 报错）
- 逐跳执行 hash join：
  1. BFS 路径推导（`ENTITY_GRAPH` + `RELATION_GRAPH`）
  2. 第一跳：用无前缀 key（如 `"user_id"`）
  3. 后续跳：用 `{path[hop_idx-1].table}.{source_key}` 前缀 key（如 `"orders.product_id"`）
  4. 批量查找 + hash map 合并

**测试覆盖**：
- `test_multi_hop_join` — users → orders → products 三跳查询通过

---

### 3. BitcaskBackend scan_filtered 修复

**问题**：使用 `PksDb::open_memory()`（BitcaskBackend）时，带过滤条件的查询返回空结果

**根因**：[bitcask_backend.rs](file:///f:/datachain/pks-db/src/storage/bitcask_backend.rs) 中的 `raw_field_matches_bincode` 使用 LEB128 varint 读取器，但 bincode v1.3 使用固定大小编码（u64 = 8 字节 LE）

**修复**：
- `read_bincode_varint` → 替换为 `read_bincode_u64`（8 字节 LE）和 `read_bincode_u32`（4 字节 LE）
- `skip_bincode_value`：enum variant 用 u32（4 字节），所有长度用 u64（8 字节）
- `raw_field_matches_bincode`：Vec 长度和 String 长度都用 u64（8 字节）

---

### 4. 测试体系完善

**测试数量**：130 个单元测试 + 集成测试全部通过

**测试隔离**：
- `TEST_LOCK` 互斥锁防止并行测试干扰全局实体图
- 唯一表名避免冲突（如 `"async_users"`、`"batch_users"`）
- 锁作用域控制：同步代码块内持锁，异步操作前释放

---

## 二、待完成工作

### 第一阶段：功能完善

#### 1. Aggregate 跨表聚合
- **目标**：JOIN 后对关联表字段做 SUM/COUNT/AVG 等聚合
- **示例**：
  ```json
  {
    "operation": "select",
    "table": "users",
    "join": [{"table": "orders", "via": "user_id"}],
    "aggregate": {"total_amount": {"field": "orders.amount", "op": "sum"}}
  }
  ```
- **实现要点**：
  - 在 JOIN 完成后，对合并后的 result_rows 按 aggregate 配置进行分组聚合
  - 需要处理字段前缀（如 `"orders.amount"` 表示 orders 表的 amount 字段）

#### 2. JOIN 后 Distinct
- **目标**：JOIN 结果去重
- **示例**：
  ```json
  {
    "operation": "select",
    "table": "users",
    "join": [{"table": "orders", "via": "user_id"}],
    "distinct": true
  }
  ```
- **实现要点**：
  - 在 JOIN 完成后，对 result_rows 按所有字段进行去重
  - 可使用 HashSet 或 BTreeSet 实现

---

### 第二阶段：性能优化

#### 3. 查询计划缓存
- **目标**：缓存 BFS 路径推导和 FilterOp 解析结果，避免重复计算
- **实现要点**：
  - 使用 LRU 缓存，key 为 `(table, filters_hash)`，value 为 `(path, filter_ops)`
  - 缓存大小可配置（如 1000 条）
  - 需要在 entity 关系变化时清空缓存

#### 4. 批量写入优化（P0）
- **当前性能**：5000 条 7ms（emdb 1ms）
- **问题**：并行编码开销巨大，双倍内存拷贝
- **优化**：删除并行编码，直接串行编码 + 单次 `append_batch`
- **预期提升**：7ms → 2ms 以内

#### 5. 主键点查短路（P0）
- **当前性能**：0.60µs（emdb 0.08µs）
- **问题**：单条查询仍走 `scan_filtered`，返回 `Vec<Row>`
- **优化**：在 `executor` 中检测是否为主键点查，直接调用 `storage.get`
- **预期提升**：0.60µs → 0.15µs

#### 6. 全表扫描投影优化（P1）
- **当前性能**：3406µs（emdb 323µs）
- **问题**：`scan` 反序列化所有字段，即使只投影部分字段
- **优化**：使用 `scan_projected` 或 `scan_raw` + 按需反序列化
- **预期提升**：3406µs → 800µs

---

### 第三阶段：协议扩展

#### 7. LEFT JOIN 支持
- **目标**：左连接，无匹配时填充 null
- **示例**：
  ```json
  {
    "operation": "select",
    "table": "users",
    "join": [{"table": "orders", "via": "user_id", "type": "left"}]
  }
  ```
- **实现要点**：
  - 在 `execute_select_joined` 中，当 join type 为 "left" 时，即使没有匹配的关联记录，也保留主表记录，关联字段填充 null

#### 8. via 消歧
- **目标**：当两个表间有多条关联路径时，指定 via 明确路径
- **示例**：
  ```json
  {
    "operation": "select",
    "table": "users",
    "join": [{"table": "products", "via": "orders"}]
  }
  ```
- **实现要点**：
  - 在 BFS 路径推导时，如果指定了 via，优先选择经过该中间表的路径

#### 9. 子查询
- **目标**：支持嵌套查询
- **示例**：
  ```json
  {
    "operation": "select",
    "table": "users",
    "filters": {
      "id": {
        "$in": {
          "operation": "select",
          "table": "orders",
          "fields": ["user_id"],
          "filters": {"amount": {"$gt": 100}}
        }
      }
    }
  }
  ```
- **实现要点**：
  - 在 `execute_select` 中，检测 filters 中是否有子查询
  - 如果有，先执行子查询，获取结果列表，再作为外层查询的过滤条件

---

## 三、文件清单

### 核心文件

| 文件 | 说明 |
|------|------|
| [engine.rs](file:///f:/datachain/pks-db/src/engine.rs) | PksDb 公共 API 层，包含异步方法 |
| [executor.rs](file:///f:/datachain/pks-db/src/executor.rs) | DSQP 执行器核心，包含多跳 JOIN 实现 |
| [protocol.rs](file:///f:/datachain/pks-db/src/protocol.rs) | DSQP 协议定义，DsqpRequest/DsqpResponse |
| [entity.rs](file:///f:/datachain/pks-db/src/entity.rs) | 实体定义和关系图管理 |
| [bitcask_backend.rs](file:///f:/datachain/pks-db/src/storage/bitcask_backend.rs) | Bitcask 存储后端实现 |
| [pks_backend.rs](file:///f:/datachain/pks-db/src/storage/pks_backend.rs) | PksBackend（emdb）存储后端实现 |
| [Cargo.toml](file:///f:/datachain/pks-db/Cargo.toml) | 依赖配置，tokio 必选 |

### 测试文件

| 文件 | 说明 |
|------|------|
| [executor.rs](file:///f:/datachain/pks-db/src/executor.rs#L1600-L1900) | 测试模块，包含异步测试、多跳 JOIN 测试 |
| [basic_crud.rs](file:///f:/datachain/pks-db/tests/basic_crud.rs) | 基础 CRUD 集成测试 |
| [batch_insert.rs](file:///f:/datachain/pks-db/tests/batch_insert.rs) | 批量插入测试 |
| [field_index.rs](file:///f:/datachain/pks-db/tests/field_index.rs) | 字段索引测试 |
| [transaction.rs](file:///f:/datachain/pks-db/tests/transaction.rs) | 事务测试 |

---

## 四、技术架构

```
┌─────────────────────────────────────────────────────────┐
│                      PksDb (API)                        │
│  execute() / execute_async() / execute_batch_async()    │
└─────────────────────────────────────────────────────────┘
                           │
                           ▼
┌─────────────────────────────────────────────────────────┐
│                   DsqpExecutor                          │
│  execute_select / execute_insert / execute_joined       │
│  多跳 JOIN / Aggregate / Distinct                       │
└─────────────────────────────────────────────────────────┘
                           │
                           ▼
┌─────────────────────────────────────────────────────────┐
│                 StorageBackend trait                     │
│  scan / scan_filtered / get / insert / delete           │
└─────────────────────────────────────────────────────────┘
                           │
              ┌────────────┴────────────┐
              ▼                         ▼
┌─────────────────────────┐ ┌─────────────────────────┐
│    BitcaskBackend       │ │      PksBackend         │
│  (自研 PksEngine)       │ │      (emdb)             │
│  mmap + 原子操作        │ │  内存映射               │
└─────────────────────────┘ └─────────────────────────┘
```

---

## 五、下一步行动

1. **优先实现 Aggregate 跨表聚合**（功能完整性）
2. **实现 JOIN 后 Distinct**（功能完整性）
3. **实现查询计划缓存**（性能优化）
4. **批量写入优化**（P0 性能优化）
5. **主键点查短路**（P0 性能优化）
