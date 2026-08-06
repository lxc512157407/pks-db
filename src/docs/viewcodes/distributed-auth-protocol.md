# node_auth + audit_table + system_tables 模块审核报告

**日期**: 2026-08-06  
**审核者**: ZCode  
**基线 commit**: `master`（2a0f4de6）  
**范围**: 
- `src/distributed/node_auth.rs`（136 行）— 节点间 SM9 签名认证配置 + 认证器
- `src/protocol/audit_table.rs`（177 行）— `__audit_log` 系统表定义 + 惰性建表
- `src/protocol/system_tables.rs`（79 行）— 系统不可变表保护机制

**核验方式**: 逐文件 Read + grep 全仓引用点确认生产接线 + 反证尝试

---

## 0. 范围与基线

三个文件分属不同模块，但共同构成"审计/认证/系统表保护"安全基础设施：

| 文件 | 职责 | 关键类型 |
|------|------|----------|
| `distributed/node_auth.rs` | 节点间 SM9 签名认证 | `NodeAuthConfig` / `NodeAuthenticator` |
| `protocol/audit_table.rs` | 审计日志系统表 | `SYS_AUDIT_LOG` / `audit_log_entity_def` / `ensure_audit_log_table` |
| `protocol/system_tables.rs` | 不可变表保护 | `IMMUTABLE_TABLES` / `is_immutable_table` / `is_op_allowed_on_immutable` |

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `node_auth.rs` 身份白名单 | `node_auth.rs:124-134` | `verify_message` 验签后遍历 `peer_identities`，不在列表中的节点直接 `PermissionDenied` |
| `node_auth.rs` 出站签名可选 | `node_auth.rs:85-104` | `local_key: Option<Sm9UserKey>` 允许仅验签不签名（服务端典型用法） |
| `audit_table.rs` 死循环规避 | `audit_table.rs:150-153` | 注释明确"刻意绕开 `PksDb::create_table`"，直接走 `storage.create_table` + `register_entity` |
| `audit_table.rs` 双检查建表 | `audit_table.rs:159-175` | `entity_graph.contains_key` + `storage.scan` 双侧检查，注释承认 scan 可能漏判但用第二检查兜底 |
| `system_tables.rs` 三层防御 | `system_tables.rs:15-19` | 协议层 (`validate.rs`) + provider 层 (`pks_provider.rs`) + engine 层 (`engine/mod.rs` + `state_machine.rs`) 独立校验 |
| `system_tables.rs` 只增不删 | `system_tables.rs:43-48` | `is_op_allowed_on_immutable` 仅允许 Select/Insert/BulkInsert，其余全拒 |

---

## 2. 必须修（🔴）

**无。** 三个模块均未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1：`SignedNodeMessage::verify` nonce 未去重（同 auth.md 🟠-3）

**位置**：`sm9_node.rs:122-125`（`node_auth.rs` 调用但实现在 `sm9_node.rs`）

`verify()` 只检查 `timestamp_ms` 在时间窗口内，不检查 nonce 是否已使用。攻击者截获有效 `SignedNodeMessage` 可在窗口内无限重放。

**当前可达性**：`grpc_transport.rs:519` 在生产路径调用 `auth.verify_message()`，gRPC transport 反序列化后直接验签。缓解因素：Raft 协议自身有 term/log index 幂等，但重放未提交条目仍可造成共识震荡。

**修复方向**：引入集群共享 nonce 缓存，在 `verify()` 中检查 nonce 唯一性。

---

## 4. 可以修（🟡）

### 🟡-1：`peer_identities` 无过期/轮换机制

**位置**：`node_auth.rs:37`

`NodeAuthConfig.peer_identities` 是 `Arc<RwLock<HashMap<NodeId, NodeIdentity>>>`，`with_peer` 插入后永久有效。集群节点轮换/扩容时，旧身份不会自动过期。

**影响面**：🟡 低。当前集群拓扑相对固定，手动重启时重建配置。长期运行的自愈集群需要动态注册/注销机制。

---

### 🟡-2：`ensure_audit_log_table` 的 `ns_exists` 检查可能漏判

**位置**：`audit_table.rs:161`

```rust
let ns_exists = matches!(storage.scan(SYS_AUDIT_LOG), Ok(_));
```

注释承认"仅依赖 storage.scan 会漏判"（某些路径 namespace 存在但 entity_graph 未注册）。代码用 `entity_graph.contains_key` 做第二检查，但 `ns_exists` 本身仍可能返回 `false` 导致重复建表（幂等但浪费）。

**修复方向**：改用 `storage.namespace_exists(SYS_AUDIT_LOG)` 或等价 API，避免 scan 全表探测。

---

## 5. 系统性观察

### 观察 1：系统表保护是"三层独立校验"的好样本

`system_tables.rs` 的三层防御架构（protocol validate → provider DML override → engine/state_machine）是审计报告中首次见到完整落地的"defense-in-depth"模式。三层各自独立调用 `is_immutable_table`，任一层失效其他层兜底。这是正确架构，应作为其他安全机制（如 RBAC deny、SSRF 防护）的参考模板。

### 观察 2：节点认证只签名不加密

`grpc_transport.rs:169-178` 对 `body_bytes` 签名后，将 `SignedNodeMessage` 序列化为 postcard 放入 HTTP header。消息体本身**不加密**——任何截获 gRPC 流的人都能看到 Raft 命令内容（AppendEntries 的 entries、VoteRequest 等）。

**设计意图**：节点认证只保证"消息来自可信节点"，不保证"消息内容保密"。这是合理的边界（加密是传输层 TLS 的责任），但注释中未明确说明，可能让未来开发者误以为 SM9 签名提供了保密性。

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|---------|------|
| 🟠-1 | `sm9_node.rs:122-125` | 已在 auth.md 🟠-3 完成，此处引用 | 保留 |
| 🟡-1 | `node_auth.rs:37` | grep `peer_identities` 写入点仅 `with_peer`，无 remove/expire | 推翻失败 → 保留 |
| 🟡-2 | `audit_table.rs:161` | 注释承认 scan 漏判风险；grep `namespace_exists` 在 StorageBackend trait → 无此方法 | 推翻失败 → 保留 |
| 观察 2 | `grpc_transport.rs:178` | 确认 sig_bytes 放 header，body 放 frame，两者均未加密 | 推翻失败 → 保留 |
|

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `node_auth.rs`(当前 working tree 已重写，移除 Sm9Authenticator，改用 Sm9UserKey 直接签名) + `audit_table.rs:159-175` + `system_tables.rs:15-48` + grep 全仓 `is_immutable_table`/`ensure_audit_log_table` 调用点
- **结论**: 🟠-1 nonce 未去重 CONFIRMED（`sm9_node.rs:122-125` verify 仅检查时间戳）；🟡-1 `peer_identities` 无过期 CONFIRMED；🟡-2 `ensure_audit_log_table` scan 漏判 CONFIRMED；系统表三层防御 CONFIRMED（`validate.rs` + `pks_provider.rs` + `engine/mod.rs` + `state_machine.rs` 四层实际比报告所称三层更多）
- **订正**: 无；注意 `node_auth.rs` 在 working tree 已重构（Sm9Authenticator → Sm9UserKey），但认证架构结论不变

---
