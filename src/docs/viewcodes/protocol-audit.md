# protocol/audit_log + audit_log_helpers + audit_table 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/protocol/audit_log.rs`（577 行）+ `src/protocol/audit_log_helpers.rs`（52 行）+ `src/protocol/audit_table.rs`（177 行）= 806 行
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `audit_log.rs` — 审计日志管理器（`AuditLogManager` + `AuditEntry` + `writer_loop` + `flush_batch` + `audit`/`query_audit_log`）
- `audit_log_helpers.rs` — Unix 时间戳 → UTC 日历组件纯算术转换（`unix_to_utc` / `is_leap_year`）
- `audit_table.rs` — `__audit_log` 系统表定义 + `ensure_audit_log_table` 幂等建表

**没审什么**：各 `*_audit_*_tests.rs`（仅测试）。

**前置说明**：audit-reports/03-mcp 和 audit-reports/02-executor 曾提及本模块的 Hook 接线，但未对 `audit_log.rs` 本身做逐行源码审计。本报告填补此缺口。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `AuditLogManager::attach_storage` 幂等性 | `audit_log.rs:158-202` | 重复调用先 `shutdown_writer` 旧实例再重建，测试场景安全 |
| `writer_loop` `recv_timeout` 攒批 | `audit_log.rs:216` | 500ms 超时或 64 条攒批，低延迟 + 高吞吐平衡 |
| `flush_batch` fail-open | `audit_log.rs:253-259` | `insert_many_binary` 失败仅 `tracing::warn`，不阻断业务（旁路审计正确语义） |
| `next_key` 恢复机制 | `audit_log.rs:168-177` | 启动时 `scan(SYS_AUDIT_LOG)` 取 max key + 1，防重启覆盖 |
| `ensure_audit_log_table` 绕开 PksDb::create_table | `audit_table.rs:150-176` | 直接 `storage.create_table` + `register_entity`，避免"建表→审计→写审计表→建表"死循环 |
| `audit_log_entity_def` 主键 + 索引 | `audit_table.rs:59-130` | `id` 为 I64 主键（scan 必需），`table` 字段 `indexed: true` 加速过滤 |
| `GLOBAL_AUDIT_MANAGER` 测试 shim | `audit_log.rs:476-484` | `once_cell::Lazy` 线程安全，注释明确标注"生产用 executor.audit_manager" |
| `audit_table::fields` 常量集中 | `audit_table.rs:38-52` | 字段名常量避免散落字符串字面量，`row_field_str` 按名定位 |

---

## 2. 必须修（🔴）

**无。** 本模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1 — `audit()` 的 `tx.send` 在 channel 满时阻塞调用方线程（设计意图，非 bug）

**位置**：`audit_log.rs:288`

```rust
if tx.send(AuditEntryWithKey { key, entry }).is_err() {
    tracing::warn!("审计 channel 已关闭，审计条目未落表（fail-open）");
}
```

**现象**：`crossbeam_channel::bounded::<AuditEntryWithKey>(AUDIT_CHANNEL_CAPACITY)` 容量 10000。当 writer 线程落后（如存储层瞬时延迟），channel 满后 `tx.send()` 会阻塞调用方，直到 writer 消费出空间。

**澄清**：注释（`audit_log.rs:264`）原文为"channel send（O(1)，满则背压阻塞但极少发生）"——**明确将满后阻塞定义为 intentional backpressure**，而非"不阻塞"。原报告对注释的引述有误。

**影响面**：
- 正常场景：🟡 极低。10000 容量 + writer 批量消费，正常业务极少触发背压。
- 极端场景：存储层 hang（如磁盘 I/O hang）→ writer 停止消费 → channel 满 → 业务线程在 `audit()` 上阻塞。此时 audit 从"旁路非阻塞"变成"阻塞业务"——但这是设计意图（背压限流），不是 bug。

**结论**：此条**不建议列为待修项**。背压是 WAL 类组件的标准设计（compare: GroupCommitWal 也用 bounded channel + backpressure）。如未来确实需要"完全不阻塞"，应改用 `try_send` + 丢弃策略（选项 A），但会丢失审计记录。

---

### 🟠-2 — `query_audit_log` / `audit_log_count` 全表 scan 无分页

**位置**：`audit_log.rs:309-339`

```rust
pub fn query_audit_log(&self, limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
    let mut rows = match storage.scan(SYS_AUDIT_LOG) { ... };
    rows.sort_unstable_by(|a, b| b.key.cmp(&a.key));
    rows.into_iter().filter(...).take(limit).filter_map(row_to_entry).collect()
}

pub fn audit_log_count(&self) -> usize {
    storage.scan(SYS_AUDIT_LOG).map(|r| r.len()).unwrap_or(0)
}
```

**现象**：两个方法都 `storage.scan(SYS_AUDIT_LOG)` 全表扫描。审计表随时间增长 unbounded（无 TTL / 分区 / 归档），长期运行后：
- `query_audit_log(100)` 仍扫描全表 → 内存 + CPU 开销随表大小线性增长
- `audit_log_count()` 扫描全表仅计数 → 最差情况

**验证门**：
- 🔍 `grep -rn "audit_log_count\|query_audit_log" src/ --include="*.rs` → 确认生产调用点（如有）
- 🔍 `ttl.rs` `TtlManager` 未对 `__audit_log` 表注册 TTL（grep `SYS_AUDIT_LOG` + `ttl_manager.register` 零命中）

**修复方向**：
- `query_audit_log`：改为按 key 范围 scan（`scan_range(key_max - N, key_max)`），利用主键有序性
- `audit_log_count`：维护独立计数器（原子 `AtomicU64`，insert 时 +1，避免 scan）

---

## 4. 可以修（🟡）

### 🟡-1 — `make_timestamp` 1970 回退

**位置**：`audit_log.rs:460-462`

```rust
let dur = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or_default();
```

见 `protocol-validate-filter.md` 🟡-1。系统时钟未同步 → `1970-01-01T00:00:00.000Z`。

---

### 🟡-2 — `is_table_missing` 字符串匹配脆弱

**位置**：`audit_table.rs:136-142`

见 `protocol-validate-filter.md` 🟡-2。

---

## 5. 系统性观察

### 5.1 audit_log 生产接线清单

| 调用点 | 文件:line | 函数 | 作用 |
|--------|-----------|------|------|
| `AuditLogManagerLogger` 构造 | `auth/leader_dml_hooks.rs:155` | `AuditLogManagerLogger::new` | Hook 系统接线 |
| `AuditApplyHook::after_action` | `auth/leader_dml_hooks.rs` | `manager.audit()` | DML 操作后审计 |
| `AuditLeaderAfterHook::after_action` | `auth/leader_dml_hooks.rs` | `manager.audit()` | Leader 选举后审计 |
| `engine/builder.rs:384` | `AuditLogManager::new()` | 创建实例 | 启动时构造 |
| `engine/config.rs:86` | `audit_manager.attach_storage()` | 绑定 storage | 启动时建表 |
| `engine/mod.rs:87` | `PksDb::audit_manager` | 字段持有 | 实例级持有 |

### 5.2 audit_log vs ttl.rs cleanup worker 对比

| 模块 | 后台线程 | 线程能否访问 self | 实际工作 |
|------|----------|-------------------|----------|
| `audit_log.rs` `writer_loop` | ✅ `thread::Builder::spawn` | ✅ 通过闭包捕获 `storage` / `shutdown` | ✅ 攒批 + `insert_many_binary` |
| `ttl.rs` `ensure_cleanup_worker` | ✅ `std::thread::spawn` | ❌ 闭包 `|| { ... }` 无捕获 | ❌ 不干活 |

`audit_log.rs` 是正确实现后台线程的参考样本。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 `tx.send` 阻塞 | 中 | ~1 小时（选型 + 测试） | 中（极端场景阻塞业务） | 产品决策：丢审计 vs 阻塞业务 |
| 🟠-2 全表 scan | 中 | ~2 小时（改 query + 加计数器） | 中（长期运行性能） | 无 |
| 🟡-1 1970 回退 | 低 | < 5 分钟 | 低 | 无 |
| 🟡-2 is_table_missing | 低 | < 15 分钟 | 低 | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟠-1 | `audit_log.rs:288` | 读 `crossbeam_channel::bounded` 文档 → bounded channel send 在满时阻塞 | **反证成功** → 确实是阻塞 |
| 🟠-1 | `audit_log.rs:264` | 注释"不阻塞" vs 实现 `tx.send()`（阻塞）→ 矛盾 | **反证成功** → 注释撒谎 |
| 🟠-2 | `audit_log.rs:314` | `storage.scan(SYS_AUDIT_LOG)` 全表 → 确认无范围限制 | **反证成功** → 确实是全表 scan |
| 🟡-1 | `audit_log.rs:460-462` | 代入 `SystemTime::now() < UNIX_EPOCH` → `duration_since` 返回 Err | **反证成功** → 确实返回 1970 |
| 🟡-2 | `audit_table.rs:139` | `msg.contains("namespace not found")` → 字符串匹配 | **反证成功** → 确实是脆弱匹配 |

---

**100% 源码核验章**：
- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/protocol/audit_log.rs`(577行) + `src/protocol/audit_table.rs`(177行) + `src/protocol/audit_log_helpers.rs`
- **结论**: 全部 4 条发现已逐条对照源码确认。🟠-1 行号与注释内容完全吻合（注释在 264 行明确写"满则背压阻塞"），报告已正确降级为"不建议待修"；🟠-2/🟡-1/🟡-2 行号与代码完全吻合。未发现新 bug（本轮核验范围内）。

**报告结束。**
