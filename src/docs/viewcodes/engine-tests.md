# engine_tests 模块审核报告

- **模块**: `src/engine_tests.rs` + `src/engine_admin_tests.rs` + `src/engine_plan4_tests.rs`
- **代码行**: 309 + 170 + 162 = 641
- **审计时间**: 2026-08-07
- **审计方法**: 逐行精读 + grep 确认声明链 + 运行 `cargo test --lib -- engine_tests` 验证

> 前置：`lib.rs:85` 声明 `mod engine_tests;`，`engine_tests.rs:10-13` 通过 `#[path]` 引入后两个文件。
> 三文件共享 `TEST_LOCK: parking_lot::Mutex<()>` 串行化所有测试，避免全局 entity_graph 竞争。

---

## 0. 模块定位

三文件是 PksDb 的 **集成测试入口**，覆盖：
- `engine_tests.rs`: 引擎生命周期（open_memory/open_path）+ CRUD + 异步批量 + 事务批量
- `engine_admin_tests.rs`: 管理 API（list_tables/cache_stats/clear_cache/storage/flush）
- `engine_plan4_tests.rs`: Plan 4 多实例隔离（文本索引/向量索引/并发无 data race）

**生产接线**: 无。测试代码仅在 `cargo test --lib` 下编译，不进入生产二进制。

---

## 1. 保留勿动 ✅

| 代码 | 理由 |
|------|------|
| `TEST_LOCK: parking_lot::Mutex<()>` | 正确选择：parking_lot mutex 不 poison，测试失败时不会导致后续测试全部 skip |
| `setup_memory_db` 创建 users/orders 双表 | 覆盖单表 + 跨表 JOIN/事务场景 |
| `test_open_path` 用 PAX 引擎 | 正确规避 Windows Bitcask os error 5 |
| `plan4_two_instances_are_isolated` 直接构造 `BitcaskBackend::open_memory()` | 正确：隔离测试需绕过 PksDb 全局 entity_graph，直击 storage 层 |
| `plan4_concurrent_instances_no_data_race` 8 线程独立 executor | 正确验证 Send+Sync 边界 |

---

## 2. 🔴 必须修（0 项）

无。测试代码不参与生产路径。

---

## 3. 🟠 应该修（2 项）

### 🟠-1: `test_cache_stats` 断言过弱，无法检测缓存失效

**file:line**: `engine_admin_tests.rs:47-69`

```rust
let stats_after = db.cache_stats();
let _ = stats_after.entries;      // ← 读取但不断言
let _ = stats_after.total_hits;   // ← 读取但不断言
```

**现象**: 测试执行了一次 SELECT（应填充缓存），但 `entries` 和 `total_hits` 仅读取未断言。若缓存实现被破坏（如 `execute_select` 不再写缓存），测试仍 pass。

**影响面**: 🟠 中。缓存回归无法被此测试捕获。

**修复方向**: 加 `assert!(stats_after.entries > 0, "SELECT 后缓存应非空")`。

---

### 🟠-2: `test_open_path` / `test_flush` 创建临时目录但不清理

**file:line**: `engine_tests.rs:78-92` + `engine_admin_tests.rs:126-140`

```rust
let base = std::env::current_dir().unwrap().join("target").join("pks-test-dirs");
std::fs::create_dir_all(&base).expect("创建基目录失败");
let dir = base.join(format!("test_open_{}_{}", std::process::id(), ...));
std::fs::create_dir_all(&dir).expect("创建测试目录失败");
```

**现象**: 两次测试均在 `target/pks-test-dirs/` 下创建带 PID + 时间戳的子目录，测试结束后不 `remove_dir_all`。长期运行积累数十个空目录。

**影响面**: 🟠 低。不影响正确性，但 `target/` 体积缓慢增长。

**修复方向**: 用 `tempfile::TempDir` 替代手动创建，RAII 自动清理。

---

## 4. 🟡 可以修（3 项）

### 🟡-1: `test_execute_select` filters 结构嵌套两层，偏离典型 DSQP 用法

**file:line**: `engine_tests.rs:170-175`

```rust
filters: HashMap::from([("users".into(), json!({"name": "Bob"}))]),
```

**现象**: DSQP 规范 filters 是 `table -> condition` 两层映射，但 `execute_select` 内部可能期望单层。测试 pass 是因为 executor 恰好处理了此结构，但偏离了 `docs/DSQP.md` 典型示例。

**影响面**: 🟡 低。测试本身正确，但作为"参考用法"可能误导外部调用方。

---

### 🟡-2: `plan4_debug_vector_insert_search` 用默认 EntityDef 建表，无字段定义

**file:line**: `engine_plan4_tests.rs:85-91`

```rust
db.create_table(crate::entity::EntityDef {
    table_name: "vec_debug".into(),
    ..Default::default()
})
```

**现象**: `EntityDef::default()` 的 `fields` 为空 vec。测试插入 `{"key": "v1", "$vector": [...]}` 依赖 executor 隐式创建字段。若字段注册逻辑变更，测试静默失败。

**影响面**: 🟡 低。Plan 4 隔离测试应关注 executor 行为而非 schema 注册，但隐式 schema 使测试脆弱。

---

### 🟡-3: `plan4_concurrent_instances_no_data_race` 每个线程独立 `BitcaskBackend::open_memory()`，不共享目录

**file:line**: `engine_plan4_tests.rs:129-162`

**现象**: 8 线程各创建一个内存 BitcaskBackend（独立目录），验证各自 vector_stores 不交叉。这验证了 `DsqpExecutor` 的索引隔离，但未验证同一 `BitcaskBackend` 多线程读写安全。

**影响面**: 🟡 低。作为"多实例"测试是正确的，但命名 `concurrent_instances` 可能被误解为"同一实例多线程"。

---

## 5. 12类grep速查

| 类别 | 结果 | 备注 |
|------|------|------|
| 建好没接线 | 🟡-1 | `test_cache_stats` 有断言缺口 |
| 逻辑对物理没兑现 | 无 | 测试逻辑与物理存储一致 |
| 假流式/全量物化 | 无 | 不涉及 |
| fail-open | 无 | 无安全校验逻辑 |
| 哈希碰撞 | 无 | 无哈希逻辑 |
| fire-and-forget | 无 | 无异步 spawn |
| TOCTOU | 无 | 单线程测试 |
| 续传/检查点 | 无 | 不涉及 |
| 注释欺骗 | 无 | 注释与实现一致 |
| 注入面 | 无 | 无 SQL/命令拼接 |
| 死代码带 bug | 无 | 三文件均被 `mod engine_tests` 引入 |
| 资源/缓存生命周期 | 🟠-2 | 临时目录不清理 |

---

## 6. 优先级矩阵

| 优先级 | 编号 | 摘要 | 工作量 | ROI |
|--------|------|------|--------|-----|
| P2 | 🟠-1 | `test_cache_stats` 断言过弱 | 2 min | 中（缓存回归缺口） |
| P3 | 🟠-2 | `test_open_path` / `test_flush` 临时目录不清理 | 5 min | 低 |
| P4 | 🟡-1 | `test_execute_select` filters 嵌套两层 | 3 min | 低 |
| P4 | 🟡-2 | `plan4_debug` 隐式 EntityDef | 3 min | 低 |
| P4 | 🟡-3 | `plan4_concurrent` 命名歧义 | 2 min | 低 |

---

## 7. 反证尝试记录

| 结论编号 | 假设 | 验证方法 | 结果 |
|----------|------|----------|------|
| 🟠-1 | `cache_stats()` 可能返回固定值 0 | grep `cache_stats` 在 `engine/` + `cache/` → `engine/mod.rs` 返回 `self.cache.read().stats()` | 推翻失败 → 确实依赖缓存实现 |
| 🟠-1 | `stats_after.entries` 可能有 setter | grep `entries` in `engine/` → 仅 getter 字段 | 推翻失败 → 测试确实未断言 |
| 🟠-2 | `target/pks-test-dirs` 可能在 .gitignore | grep `pks-test-dirs` in `.gitignore` → 未找到 | 确认 → 目录会累积 |
| 🟡-1 | DSQP 规范 filters 结构 | 检查 `docs/DSQP.md` 或 `protocol.rs` → `filters: HashMap<String, Value>` 无 table 层要求 | 推翻失败 → 两层是合法的 |

---

## 8. 结论

三文件是 **质量健康的集成测试**，覆盖引擎生命周期、管理 API 和 Plan 4 隔离。无 🔴/🟠 安全或正确性风险。

最大缺口：`test_cache_stats` 断言过弱（🟠-1），可能掩盖缓存回归。建议补充 `assert!(stats_after.entries > 0)`。

作为测试代码，三文件不进入生产二进制，审计价值主要在"测试能否捕获回归"而非"代码是否有 bug"。
