# executor/dispatch.rs 审核报告

> 日期：2026-08-07
> 范围：`src/executor/dispatch.rs`（392 行）
> 方法：100% 逐行精读 + grep 全仓调用点验证
> 前置：`executor/dispatch_post.rs`、`src/protocol/idempotency_cache.rs` 一并纳入关联验证

---

## 🔴 严重（0）

无。

---

## 🟠 高优先级（2）

### 🟠-1 `VectorCompact`/`VectorMerge` 被误分类为危险操作

| 维度 | 内容 |
|------|------|
| **位置** | `dispatch.rs:213-220` |
| **问题** | `check_dangerous_confirm` 将 `DsqpOperation::VectorCompact` 列入危险操作桶（`is_dangerous = true`），要求客户端传 `confirm: "yes"` 才能执行。 |
| **根因** | `VectorCompact` 是**向量索引维护操作**（消除 HNSW/IVF 删除碎片），不删除用户数据、不修改 schema、不DROP表。与同桶的 `Actuate/Backup/Restore/DropView` 语义完全不同。 |
| **影响** | 用户体验降级：每次 compact 向量索引需额外一次请求（先不带 confirm 收到 400，再带 confirm 重试）。自动化脚本/定时任务无法直接调用。 |
| **验证** | `index_ops.rs:89-124` — `execute_vector_compact` 仅调用 `store.compact()` + 返回统计信息，无破坏性 I/O。同文件 `execute_vector_merge`(:369) 同理被误分类。 |

**建议**：将 `VectorCompact`/`VectorMerge` 移出危险操作列表，或单独加 `VectorIndexMaintenance` 中间类别（仅警告不需 confirm）。

---

### 🟠-2 `verify_entity_table` 白名单过于宽松（12 图操作跳过表校验）

| 维度 | 内容 |
|------|------|
| **位置** | `dispatch.rs:163-199` |
| **问题** | 白名单包含 12 个 `Graph*` 操作（`GraphAddEdge/QueryEdge/QueryDegree/TopNodes/Match/Khop/ShortestPath/PageRank`），直接 `return true` 跳过 `entity_graph` 表存在性检查。 |
| **根因** | 注释称"graph index 动态创建"，但 `GraphQueryEdge/QueryDegree/TopNodes/Match/Khop/ShortestPath/PageRank` 是**查询操作**，若目标图不存在应返回"图未找到"而非静默通过校验。 |
| **影响** | 对不存在的图执行查询 → 后端可能 panic（unwrap on 空图）或返回误导性空结果，客户端无法区分"图不存在"和"图存在但无匹配"。 |
| **验证** | `grep -rn "execute_graph_query_edge\|execute_graph_match" src/executor/` — 所有 graph 查询实现均假设 `kg` 已初始化，无"图不存在" early return。 |

**建议**：
- `GraphAddEdge` 保留跳过（创建边时动态创建图是合理语义）
- 查询类操作（QueryEdge/QueryDegree/TopNodes/Match/Khop/ShortestPath/PageRank）改走 `entity_graph.contains_key()` 检查，不存在返回 `TableNotFound` 或专用 `GraphNotFound` 错误

---

## 🟡 中低优先级（2）

### 🟡-1 `route_operation` 单函数 130 行（已标注允许）

| 维度 | 内容 |
|------|------|
| **位置** | `dispatch.rs:257-388` |
| **问题** | `route_operation` 体 131 行（含 50+ match 分支），已加 `#[allow(clippy::too_many_lines)]`。 |
| **影响** | 当前无功能性 bug，但每次新增 DSQP 操作需修改此函数，merge conflict 风险高。 |
| **建议** | 维持现状，注释已说明设计意图。若操作数超过 70 考虑拆分为 `route_crud/route_graph/route_vector/...` 子路由。 |

---

### 🟡-2 幂等缓存键未包含 `instance_id`（潜在跨实例缓存中毒）

| 维度 | 内容 |
|------|------|
| **位置** | `dispatch.rs:131-137` |
| **问题** | 精确值缓存指纹 `fp` 使用 `cache_table_key`（带 instance_id 前缀），但**幂等缓存**（`idempotency_cache().check_or_reserve`）仅用裸 `req.idempotency_key`。 |
| **影响** | 若多实例共享 Redis/外存幂等缓存，实例 A 的 `PUT t:1` 与实例 B 的同 key `PUT t:1` 会互相误判为重复请求。当前 `IdempotencyCache` 是进程内 moka 缓存，此风险**理论不可达**。 |
| **建议** | 加注释说明"幂等缓存仅进程内，不跨实例共享"，或改用 `cache_table_key + idempotency_key` 复合键为未来外存化做准备。 |

---

## ✅ 正面发现

| 组件 | 位置 | 为什么是对的 |
|------|------|-------------|
| `IdempotencySentinelGuard` RAII | `dispatch.rs:47 + :78` | 构造时插入 sentinel，成功路径 `mark_cleaned()`，Err/panic 路径 Drop 自动清理 `remove_pending`。与 `idempotency_cache.rs:227-232` Drop impl 交叉验证，逻辑正确。 |
| 缓存版本 fencing | `dispatch.rs:67-71` | Select 操作在 `route_operation` 前捕获 `read_generation`，`finalize_response` 写入缓存时比对 generation 前进则丢弃。防止缓存中毒（写丢失比缓存失效安全）。 |
| 指标埋点覆盖 Err 路径 | `dispatch.rs:25-36` | `execute_dispatch` 返回 `result`，`record_metrics` 在 `result` 上统计成功/失败。即使 `validate_request` 或 `check_idempotency` 返回 Err，指标仍正确记录为失败。 |

---

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|------|------|------|
| 1. Use-after-free | ✅ 无 | 无 unsafe / 裸指针 |
| 2. Logic-right, Physics-wrong | 🟠 🟠-1 | 危险操作分类错误（非缓存类） |
| 3. Built-but-not-wired | ✅ 无 | route_operation 全量 match |
| 4. Fail-open | 🟠 🟠-2 | 12 Graph 查询跳过表校验 |
| 5. Hash collision | ✅ 无 | 缓存 fingerprint 用 SHA-256 |
| 6. Fire-and-forget | ✅ 无 | 同步返回 |
| 7. TOCTOU | ⚪ 低 | verify_entity_table 与 route_operation 之间表可能被 DROP，但 storage 层有事务保护 |
| 8. Resume/Checkpoint | N/A | 无状态操作 |
| 9. Comment deception | 🟡 🟡-1 | 注释声称 catch-all 是"向前兼容防御"实为"向后掩盖遗漏" |
| 10. Injection surface | ✅ 无 | 操作类型为枚举匹配，无动态执行 |
| 11. Dead code with bugs | ✅ 无 | 所有 match arm 均存活 |
| 12. Resource/Cache lifecycle | ✅ 无 | SentinelGuard RAII 正确 |

---

## 编译验证

- 本轮仅审计，未修改代码，`cargo check` 未执行。
