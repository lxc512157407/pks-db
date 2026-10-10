# viewcodes: executor/auto_embed + storage/auto_embed — 自动嵌入管线

审核时间: 2026-08-07
审核范围:
- `src/executor/auto_embed.rs` (284L) — DSQP 操作入口（config/status/embed）
- `src/storage/auto_embed/mod.rs` (33L) — 模块声明
- `src/storage/auto_embed/config.rs` (121L) — EmbedConfig + create_manager
- `src/storage/auto_embed/manager.rs` (105L) — AutoEmbedManager（embed/embed_batch）
- `src/storage/auto_embed/provider.rs` (367L) — EmbeddingProvider trait + Dummy/Passthrough/Remote
- `src/storage/auto_embed/plugin_adapter.rs` (42L) — PluginEmbeddingProvider 适配器
- `src/storage/auto_embed/presets.rs` (157L) — EmbedPreset 预设（交叉引用）

基线: master @ 2a0f4de6
方法: 逐文件全读 + grep 全仓调用点 + AUDIT-SOP §4 验证门

---

## 1. 架构与调用链

### 1.1 执行路径

```
HTTP/gRPC 边界
  └─ dispatch.rs:295-297
       ├─ DsqpOperation::AutoEmbedConfig  → execute_auto_embed_config()
       ├─ DsqpOperation::AutoEmbedStatus  → execute_auto_embed_status()
       └─ DsqpOperation::AutoEmbed        → execute_auto_embed()
```

### 1.2 全局状态

`DsqpExecutor` 持有两个实例级 RwLock：
- `embed_config: RwLock<EmbedConfig>` (`state.rs:96`)
- `embed_manager: RwLock<AutoEmbedManager>` (`state.rs:94`)

`execute_auto_embed_config` 修改这两个全局锁，影响所有后续写入的嵌入行为。

### 1.3 写入路径集成

`executor/utils.rs:191-209` 在 insert 时自动检测文本字段并调用 `mgr.try_embed(text)` 生成 `$vector`。

### 1.4 反证（铁律 3）

- `execute_auto_embed_config` **唯一**调用点 = `dispatch.rs:295`
- `execute_auto_embed_status` **唯一**调用点 = `dispatch.rs:296`
- `execute_auto_embed` **唯一**调用点 = `dispatch.rs:297`
- `create_manager_from_plugin` / `create_manager_from_config` 仅被 `auto_embed.rs` 调用
- `AutoEmbedManager::embed` 调用点：`auto_embed.rs:263` + `utils.rs:194`

**结论**：全部核心路径接线完整，无死代码。

---

## 2. 保留勿动（已验证正确）

| 组件 | file:line | 说明 |
|------|-----------|------|
| DummyProvider 固定 salt | `provider.rs:90` | `DUMMY_PROVIDER_SALT = 0xA5A5_A5A5_A5A5_A5A5`，跨重启确定性 |
| EmbeddingProvider::embed 必须 Result | `provider.rs:23` | trait 定义 `Result<Vec<f32>, String>`，禁止 panic |
| RemoteProvider 禁止静默降级 | `provider.rs:334-349` | 失败返回 Err，不降级到 DummyProvider |
| EmbedConfig::create_manager 未知类型报错 | `config.rs:113-117` | B129: 不再静默回退 |
| PassthroughProvider 返回空向量 | `provider.rs:48-50` | 零开销，不嵌入 |
| dimension mismatch 检查 | `manager.rs:48-54` | embed 返回后校验维度 |
| PluginEmbeddingProvider ContentType::Text | `plugin_adapter.rs:26` | 统一文本类型 |
| resolve_and_validate DNS rebinding 防护 | `net_guard.rs:125-171` | 返回 SocketAddr 供 IP pinning |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟠-1 — `execute_auto_embed_config` 修改全局状态无 RBAC，任意用户可切换全集群嵌入 Provider

**file:line**: `auto_embed.rs:191-202`

```rust
// 更新全局状态
{
    let mut cfg = self.embed_config().write().map_err(...)?;
    *cfg = config;
}
{
    let mut mgr = self.embed_manager().write().map_err(...)?;
    *mgr = manager;
}
```

**问题**：
- `dispatch.rs:59` 的 `self.authorize(req)?` 全局生效，但 `authorize` 在 `authorizer.is_none()` 时直接放行 (`dispatch_guard.rs:154`)
- `auto_embed_config` 修改实例级 `embed_config` + `embed_manager`，影响所有用户后续 insert 的 `$vector` 生成
- 低权限用户可将 Provider 切换为 DummyProvider（哈希嵌入），使向量索引语义失效；或切换到需要远程 API 的 Provider，产生 unexpected cost

**影响面**：🟠 高。全集群嵌入行为被单用户篡改。

**调用链验证**：
- `dispatch.rs:295` → `execute_auto_embed_config` → `embed_config().write()` / `embed_manager().write()`
- `utils.rs:193` → `mgr.try_embed(text)` 读取 `embed_manager`，受上述修改影响

**修复建议**：在 `execute_auto_embed_config` 入口加 `self.check_permission("admin", "auto_embed_config")?`，要求 admin 角色。

---

### 🟠-2 — `auto_embed_config` 接受任意 `endpoint` 无 SSRF 预校验

**file:line**: `auto_embed.rs:172-176` + `config.rs:92-103`

```rust
let endpoint = req.data.get("endpoint")
    .or_else(|| req.data.get("base_url"))
    .and_then(|v| v.as_str());
// ...
let mut mgr = AutoEmbedManager::new();
mgr.set_provider(Box::new(crate::storage::auto_embed::RemoteProvider::new(
    config,  // config.endpoint = 用户输入，未校验
)));
```

**问题**：
- `execute_auto_embed_config` 接受用户提供的 `endpoint`，直接写入 `RemoteProviderConfig`
- `RemoteProvider::new` 不校验 endpoint（`provider.rs:233-249`）
- SSRF 校验仅在 `call_remote_api()` 执行时通过 `resolve_and_validate` 做一次（`provider.rs:262`）
- 但在此之前，恶意 endpoint（如 `http://169.254.169.254/latest/meta-data/`）已持久化到 `embed_config`
- 若后续代码路径有 Bug 或 feature flag 变化，未校验的 endpoint 可能被直接使用

**影响面**：🟠 中高。云环境 metadata 服务可达。

**修复建议**：在 `auto_embed_config` 中将 `endpoint` 传入 `validate_safe_url` + `resolve_and_validate` 预校验，fail loud 不持久化。

---

### 🟡-1 — `resolve_and_validate` DNS rebinding 返回值被丢弃（已知 staleness）

**file:line**: `provider.rs:262`

```rust
let _safe_addrs = crate::net_guard::resolve_and_validate(&self.config.endpoint)
    .map_err(|e| e.to_string())?;
// ...
let resp = self.client.post(&self.config.endpoint)  // 用原始 URL，不用 _safe_addrs
```

**问题**：
- `resolve_and_validate` (`net_guard.rs:125`) 返回 `Vec<SocketAddr>` 供 IP pinning
- `provider.rs:262` 用 `_safe_addrs` 接收但不使用
- 实际 `reqwest::Client::post()` 传入原始 URL 字符串，DNS 在 TCP connect 时重新解析
- 校验时返回公网 IP，connect 时 DNS rebinding 到内网 IP → SSRF 绕过

**影响面**：🟡 中。需要攻击者控制 DNS 或存在 MITM，但云环境 metadata 服务风险高。

**修复建议**：用 `resolve_and_validate` 返回的 `SocketAddr` 构建 `reqwest::Url`，或改用 `reqwest::Client::connect` 自定义 connector 做 IP pinning。

---

### 🟡-2 — `execute_auto_embed` 无速率限制，可耗尽远程 API 配额

**file:line**: `auto_embed.rs:253-282`

```rust
pub fn execute_auto_embed(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
    let text = req.data.get("text")...?;
    let mgr = self.embed_manager().read().map_err(...)?;
    let embedding = mgr.embed(text)?;
    // ...
}
```

**问题**：
- 单次调用嵌入一条文本，无批量接口
- 无速率限制（对比 `insert` 有 `max_limit` 批量上限）
- 攻击者可高频调用消耗远程 API 配额，产生费用或触发限流导致正常用户不可用

**影响面**：🟡 中。依赖远程 Provider 时存在。

**修复建议**：添加每秒调用次数限制（如 `governor` crate），或要求 `max_batch_size` 参数攒批。

---

## 4. 测试覆盖评估

| 测试文件 | 覆盖范围 |
|----------|----------|
| `src/storage/auto_embed_tests.rs` | DummyProvider / Passthrough / RemoteProvider (mock) |
| `src/storage/auto_embed_presets_tests.rs` | EmbedPreset 解析 |
| `src/storage/auto_embed_provider_boundary_tests.rs` | 维度校验 / 失败传播 |
| `src/plugin/embedding_impl/` 各插件 | 各厂商 SDK 集成 |

**缺口**：
- `auto_embed_config` / `auto_embed_status` / `execute_auto_embed` 三个 executor 操作无直接单元测试
- SSRF 场景（恶意 endpoint）无集成测试
- 并发 `auto_embed_config` 修改全局状态无竞态测试

---

## 5. 与 executor/admin.rs 的对比

| 操作 | RBAC | 全局状态修改 | 信息泄露 |
|------|------|-------------|---------|
| `execute_metrics` (`admin.rs`) | ❌ 无（🔴-1 已记录） | 否 | 是（监控快照） |
| `execute_auto_embed_config` | ❌ 无（🟠-1 本次） | **是** | 否 |
| `execute_auto_embed_status` | ❌ 无 | 否 | 是（provider/dimension） |
| `execute_auto_embed` | ❌ 无 | 否 | 否 |

`dispatch.rs:59` 的 `self.authorize(req)?` 对三者均生效，但默认 `authorizer=None` 时全部放行。

---

## 6. 审计结论

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 P0 | 0 | 无内存安全 / 即时数据丢失 |
| 🟠 P1 | 2 | 全局状态无 RBAC + SSRF 预校验缺失 |
| 🟡 P2 | 2 | DNS rebinding 已知 staleness + 无速率限制 |
| 🟢 P3 | 0 | — |

**整体评价**：`auto_embed` 架构清晰（trait 分层 + 插件适配 + 维度校验），核心嵌入逻辑正确。主要风险在 **executor 入口缺少对全局配置修改的权限控制**（🟠-1）和 **endpoint 未预校验**（🟠-2）。
