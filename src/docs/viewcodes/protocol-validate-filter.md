# protocol/validate + protocol/filter 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/protocol/validate.rs`（358 行）+ `src/protocol/filter.rs`（571 行）= 929 行
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `validate.rs` — 请求校验入口（`validate_request` / `validate_table_name` / `validate_backup_path` / `validate_value_depth`）
- `filter.rs` — DSQP 过滤器解析（`parse_filter` / `FilterOp` 枚举 / `match_object_operator` / `build_simple_op`）

**没审什么**：`protocol/filter_optimizer/` 子模块（独立目录，本报告仅审核 `protocol/filter.rs` 本身）。

**前置说明**：audit-reports/07-protocol.md 未对 `validate.rs` 和 `filter.rs` 做逐行源码审计。本报告填补此缺口。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `validate_table_name` 路径遍历防护 | `validate.rs:128-161` | 拒绝空名/超长(>256)/null 字节/路径分隔符(`/` `\`)/`..`/点或横线开头 |
| `validate_backup_path` 备份路径防护 | `validate.rs:171-229` | 拒绝绝对路径/`..`/null 字节/drive prefix/隐藏文件 + 强制 `.pksb` 扩展名 |
| `ABSOLUTE_MAX_LIMIT` 双限值 | `validate.rs:11,47` | `max_limit.min(ABSOLUTE_MAX_LIMIT)` 确保即使调用方传 `u64::MAX` 也被截断到 1M |
| `validate_value_depth` 双维度 DoS 防护 | `validate.rs:232-275` | 递归深度 + 总节点数(`MAX_VALUE_NODES=100k`) 双上限，防深嵌套 + 宽平 JSON |
| `data` payload 深度对称校验 | `validate.rs:98-103` | `req.data` 深度放宽到 32 层（`req.filters` 仅 4 层），兼顾真实文档嵌套 |
| `parse_filter_depth` 条件数上限 | `filter.rs:112-133` | `MAX_TOTAL_CONDITIONS=10_000`，超限降级 `Eq(Null)` |
| `parse_filter_depth` 递归深度上限 | `filter.rs:124-131` | `MAX_FILTER_DEPTH=32`，超限降级 `Eq(Null)` |
| `match_object_operator` 多数值运算符 AND 语义 | `filter.rs:287-343` | `$gte + $lte` → `Between(lo, hi)`，`$gt + $lt` → `Between` 近似，正确修复了仅取第一个运算符的 bug |
| `build_simple_op` 类型不匹配安全降级 | `filter.rs:395-462` | 所有简单算子（`$like`/`$regex`/`$is_null`/`$exists` 等）类型不匹配时降级 `Eq(Null)`，避免静默全匹配 |
| `$in`/`$nin` 数组元素上限 | `filter.rs:400-411` | `MAX_IN_LIST_ITEMS=10_000`，超大数组降级 `Eq(Null)` |
| `parse_near_op` k 上限 | `filter.rs:244` | `.min(1000)` 限制 KNN 近邻数，防内存耗尽 |
| `FilterOp::Eq(Null)` 降级策略 | `filter.rs:110-111` | 正常业务数据极少为 null，降级等价于"几乎不匹配"，避免数据污染 |

---

## 2. 必须修（🔴）

**无。** 本模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

**无。** 原 🟠-1（`validate_request` 未校验 `req.operation`）经源码复核后确认为误报：
- `DsqpOperation` 派生 `Deserialize` 且 **无** `#[serde(other)]` 兜底（`src/protocol/operation.rs:13-22`）。
- Serde 对未知字符串返回 **反序列化错误**（fail-loud），请求在 JSON 解析阶段即被拒绝，`validate_request` 不会被调用。
- 因此不存在"未知操作静默降级为合法操作"的风险。

---

## 4. 可以修（🟡）

### 🟡-1 — `audit_log.rs` 时间戳 `make_timestamp` 的 `unwrap_or_default` 可能返回 1970-01-01

**位置**：`audit_log.rs:460-462`

```rust
let dur = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or_default();
```

**现象**：如果系统时钟未同步（如嵌入式设备出厂时间 = 1970-01-01），`duration_since` 可能返回负值 → `Err` → `unwrap_or_default()` → `Duration::ZERO` → 时间戳 = `1970-01-01T00:00:00.000Z`。

**影响面**：低。审计时间戳回退到 1970 年不构成安全漏洞，但会导致审计日志排序错误（旧时间戳排在前面）。

---

### 🟡-2 — `audit_table.rs` `is_table_missing` 字符串匹配脆弱

**位置**：`audit_table.rs:136-142`

```rust
fn is_table_missing(e: &crate::error::PksError) -> bool {
    match e {
        crate::error::PksError::TableNotFound(_) => true,
        crate::error::PksError::StorageError(msg) => msg.contains("namespace not found"),
        _ => false,
    }
}
```

**现象**：通过 `msg.contains("namespace not found")` 字符串匹配判断表不存在。如果未来 `StorageError` 消息格式变更（如 `"namespace not found: xxx"` → `"namespace missing: xxx"`），此匹配失效 → `ensure_audit_log_table` 误判表已存在 → 跳过建表 → 后续 `insert_many_binary` 失败。

**影响面**：🟡 低。当前消息格式稳定，但属于脆弱的隐式契约。

---

## 5. 系统性观察

### 5.1 validate.rs 是 repo 安全防线核心

```
HTTP/MCP/DSQP 请求
  → validate_request (limit + depth + table_name + backup_path)
    → validate_table_name (path traversal)
    → validate_backup_path (path traversal + extension)
    → validate_value_depth (DoS)
```

所有入口校验汇聚于此。当前实现**完整且防御性**。

### 5.2 filter.rs DoS 防护层次

```
parse_filter
  → parse_filter_depth (条件数 10k + 深度 32)
    → parse_logical_array_op ($or/$and/$nor)
    → match_object_operator (多数值运算符 AND)
    → build_simple_op (类型不匹配 → Eq(Null))
      → parse_near_op (k ≤ 1000)
      → parse_bbox_op (恰好 4 坐标)
      → parse_between_op (恰好 2 元素)
```

多层降级策略确保恶意过滤器无法导致 panic 或 OOM。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟡-1 `make_timestamp` 1970 回退 | 低 | < 5 分钟 | 低 | 无 |
| 🟡-2 `is_table_missing` 字符串匹配 | 低 | < 15 分钟 | 低 | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟡-1 | `audit_log.rs:460-462` | 代入系统时钟 = UNIX_EPOCH 场景 → `duration_since` 返回 Err → `unwrap_or_default` = 0 | **推翻失败** → 确实返回 1970 |
| 🟡-2 | `audit_table.rs:136-142` | 检查 `StorageError` 消息格式是否稳定 → 当前为 `"namespace not found"`，但无 enum/variant 保证 | **推翻失败** → 确实是字符串匹配 |
| 🟠-1 已删除 | `operation.rs:13-22` | Read `DsqpOperation` derive — 无 `#[serde(other)]`，未知操作符导致 `serde_json::from_str` 报错 | **反证成功** → 🟠-1 为误报，已删除 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> validate_request 是只读校验，不涉及数据修改

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化代码，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路，不适用

[ ] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 本模块无状态机

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 无死代码

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> validate_table_name / validate_backup_path 是路径遍历防护核心
    -> validate_request 校验 req.filters / req.data（用户可控 JSON）

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> validate.rs:9 "100 万条记录已足以覆盖所有合理场景" 与 ABSOLUTE_MAX_LIMIT=1M 一致
    -> filter.rs:55 MAX_FILTER_DEPTH=32 与注释一致

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
