# net_guard 模块审核报告

> 审核基线：`AUDIT-SOP.md`
> 审核日期：2026-08-07
> 审核范围：`src/net_guard.rs`（481 行）+ `src/net_guard_core.rs`（473 行）
> 审核方法：逐文件精读 + grep 全链路调用核验 + 调用点上下文抽查

---

## 0. 范围与基线

### 0.1 模块职责

`src/net_guard/` 是 PKS-DB 的 **SSRF 防护网络层**，职责单一但安全关键：

- **`net_guard.rs`**：对外 API。提供 `validate_safe_url`（文本层）、`resolve_and_validate`（DNS 层 + IP pinning）、`validate_db_host` / `validate_db_conn_str`（数据库连接串）、`extract_db_host`（连接串 host 提取）。
- **`net_guard_core.rs`**：内部实现。IP 分类（`is_ip_unsafe` / `is_ipv4_unsafe_addr` / `is_ipv6_unsafe_addr`）、host 分类（`is_unsafe_host` / `is_unsafe_ipv6` / `is_ipv4_mapped_unsafe`）、IPv6 规范化（`normalize_ipv6`）、IPv6 嵌入 IPv4 提取（`ipv6_embedded_ipv4`）。

### 0.2 生产接线（已验证）

| 调用点 | file:line | 函数 | 说明 |
|--------|-----------|------|------|
| `executor/actuate_helpers.rs` | 47, 82-86 | `resolve_and_validate` | Webhook HTTP POST，IP pinning 连接 |
| `executor/call.rs` | 105 | `resolve_and_validate` | HTTP function call（reqwest），首跳校验 |
| `datafusion/migration_scheduler.rs` | 291 | `validate_safe_url` | 迁移 webhook 通知 |
| `mcp/admin/import.rs` | 225, 493 | `validate_db_host` | `/api/import/preview` + `/api/import/execute` 数据库直连 |
| `mcp/admin/import.rs` | 985 | `validate_db_conn_str` | `/api/foreign/register` 外部表注册 |
| `storage/auto_embed/provider.rs` | 262 | `resolve_and_validate` | 远程 embedding API 调用 |
| `plugin/embedding_impl/*.rs` | 多处 | `validate_safe_url` | 智谱/Cohere/通义/OpenAI/Ollama/火山引擎 endpoint 校验 |

### 0.3 审计重点

- 文本层检查是否覆盖所有已知绕过向量（进制 IP、IPv6 嵌入、`.internal` 后缀等）？
- DNS rebinding 防护是否真正生效（IP pinning 是否落地）？
- 数据库连接串校验是否有遗漏路径？
- IPv6 处理是否有规范化导致的误判/漏判？

---

## 1. 保留勿动（已验证正确）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `validate_safe_url` 双层协议检查 | `net_guard.rs:38-50` | 先 `to_lowercase()` 检查前缀，再对原始 URL 做大小写比对；双重检查防止 `HttP://` 绕过 |
| `validate_safe_url` 尾部点号剥离 | `net_guard.rs:67` | `trim_end_matches('.')` 防止 `127.0.0.1.` 绕过 |
| `resolve_and_validate` 文本先于 DNS | `net_guard.rs:127` | `validate_safe_url(url)?;` 先于 `to_socket_addrs()`，防止进制 IP 绕过 DNS 层 |
| `resolve_and_validate` IP pinning 返回 | `net_guard.rs:162-163` | 返回 `Vec<SocketAddr>` 供调用方用 IP 直接连接，消除 DNS rebinding TOCTOU |
| `extract_db_host` userinfo 剥离 | `net_guard.rs:211` | `rsplit_once('@')` 正确处理 `user:pw@host:port` 双冒号 |
| `validate_db_host` DNS rebinding 防护 | `net_guard.rs:291-302` | `(host, 0u16).to_socket_addrs()` 解析所有 IP 并逐个 `is_ip_unsafe` |
| `is_ip_unsafe` 分层分发 | `net_guard_core.rs:8-13` | V4/V6 分别路由，逻辑清晰 |
| `is_ipv4_unsafe_addr` 保留段覆盖 | `net_guard_core.rs:15-25` | loopback/unspecified/private/link-local + 0.0.0.0/8 + 192.0.0.0/24 + 198.51.100.0/24 + 203.0.113.0/24 |
| `is_ipv6_unsafe_addr` ULA/LL 检查 | `net_guard_core.rs:39-45` | fe80::/10（shift right 6 == 0x3fa）+ fc00::/7（shift right 9 == 0x7e）位运算精确 |
| `ipv6_embedded_ipv4` 6to4/ISATAP/compatible | `net_guard_core.rs:168-210` | 4 类 IPv6 嵌入 IPv4 全部覆盖 |
| `is_unsafe_host` 域名后缀 | `net_guard_core.rs:263-265` | `.internal` / `.local` / `.localhost` 三后缀全覆盖 |
| `is_localhost_ipv6` 多形式 | `net_guard_core.rs:283-286` | `::1` / `::0:1` / `0::1` / `[::]` / `[::1]` / `[0::1]` |
| fail-closed 一致性 | 全模块 | 所有 `Err` 路径提前返回，无"静默放行"分支 |

---

## 2. 必须修 (🔴)

**无。**

本模块未发现当前可达的必须修缺陷。所有安全关键路径均 fail-closed，DNS rebinding 防护已通过 IP pinning 落地，文本层检查覆盖已知绕过向量。

---

## 3. 应该修 (🟠)

### 🟠-1 reqwest 路径 IP Pinning 名存实亡

**file:line**：
- `src/executor/call.rs:105`
- `src/storage/auto_embed/provider.rs:262`

```rust
// call.rs:105
let _safe_addrs = crate::net_guard::resolve_and_validate(url)?;
// 后续用 reqwest::blocking::Client 直接发送，_safe_addrs 被丢弃

// provider.rs:262
let _safe_addrs = crate::net_guard::resolve_and_validate(&self.config.endpoint)
    .map_err(|e| e.to_string())?;
// 后续用 reqwest::Client 直接发送，_safe_addrs 被丢弃
```

**现象**：`resolve_and_validate` 返回 `Vec<SocketAddr>` 供调用方做 IP pinning，但在 `call.rs` 和 `provider.rs` 中，返回值被绑定为 `_safe_addrs`（前缀下划线=显式丢弃），后续仍用原始 URL 交给 reqwest 自行 DNS 解析。reqwest 的默认 connector 会在每次请求时重新解析 DNS，**DNS rebinding 防护在此路径形同虚设**。

**验证门**：
- 反证尝试：grep `safe_addrs` 在 `call.rs` → `:105` 定义，`_safe_addrs` 前缀丢弃，零后续使用。
- 反证尝试：grep `safe_addrs` 在 `provider.rs` → `:262` 定义，`_safe_addrs` 前缀丢弃，零后续使用。
- 反证尝试：grep `reqwest::blocking::ClientBuilder::new_connector` 或 `reqwest::dns::HttpsConnector` → 零命中，项目未自定义 DNS resolver。
- **反证失败，结论保留。**

**影响面**：
- **当前**：🟠 中。所有通过 `call_http`（AI function call）和 `DummyProvider::call_remote_api`（auto_embed）的出站请求均不受 IP pinning 保护。攻击者若控制 DNS 服务器，可在 `resolve_and_validate` 校验通过后将 reqwest 的后续请求重定向到内网。
- **缓解因素**：`validate_safe_url` 的文本层检查仍在（host 必须是域名或 IP，不能是 `127.0.0.1` 等直接 IP）；但 DNS rebinding 攻击正是利用"首次解析公网 IP，后续解析内网 IP"的时间差，文本层无法防御此类攻击。

**修复方向**：
- 选项 A（推荐）：为 reqwest 自定义 `reqwest::dns::DnsOverHttps` 或 `reqwest::dns::GaiResolver`，在 connector 层注入 IP pinning（仅连接 `resolve_and_validate` 返回的 IP）。
- 选项 B：降级为 `TcpStream::connect(first.ip())` + 手动 HTTP 请求（同 `actuate_helpers.rs` 的 HTTP 分支），牺牲 TLS 支持（需要 `reqwest` 的 TLS）。
- 选项 C（临时缓解）：在 `resolve_and_validate` 校验通过后，缓存结果 5 秒，同一 URL 在缓存有效期内复用同一组 IP（降低 rebinding 时间窗口）。

**工作量**：A 选项中等（需引入 `trust-dns` 或 `hickory-dns`）；B 选项小但牺牲功能；C 选项 30 分钟但不根治。

**副作用**：无。

---

## 4. 可以修 (🟡)

### 🟡-1 `is_numeric_ip_representation` 是死代码

**file:line**: `src/net_guard_core.rs:50-52`

```rust
pub fn is_numeric_ip_representation(host: &str) -> bool {
    host.chars().all(|c| c.is_ascii_digit() || c == '.')
}
```

**现象**：全仓 `grep is_numeric_ip_representation` → 仅定义处，零调用点。

**验证门**：grep 全仓零命中。

**影响面**：🟡 低。当前无代码路径使用此函数，不影响运行。

**修复方向**：删除函数及 `#[cfg(test)]` 中相关测试（如有）。或实现其设计意图（检测八进制/十进制 IP 表示如 `2130706433` → `127.0.0.1`）。

---

### 🟡-2 `normalize_ipv6` 对非 IPv6 输入返回 IPv4-mapped 形式

**file:line**: `src/net_guard_core.rs:57-59`

```rust
if !normalized.contains(':') {
    // 纯数字 IPv4 或域名：作为 IPv4-mapped 处理（用于 check_ipv4）
    return format!("::ffff:{}", normalized);
}
```

**现象**：当输入为纯 IPv4（如 `127.0.0.1`）或域名（如 `example.com`），`normalize_ipv6` 返回 `::ffff:127.0.0.1` 或 `::ffff:example.com`。后续 `is_unsafe_ipv6` 会收到此字符串，但对 `::ffff:example.com` 这种无效 IPv6 形式，`is_unsafe_ipv6` 的 `matches!` 不会命中，最终返回 `false`（放行）。

**影响面**：🟡 低。当前调用链为 `validate_safe_url` → `is_unsafe_host`（先于 IPv6 检查），`is_unsafe_host` 已对域名和 IPv4 做 `check_ipv4` 检查，因此 `normalize_ipv6` 的降级路径不会被触发。但若未来有代码直接调用 `normalize_ipv6` → `is_unsafe_ipv6` 且跳过了 `is_unsafe_host`，域名会被错误地构造为 `::ffff:example.com` 并放行。

**修复方向**：在 `normalize_ipv6` 开头判断输入是否含 `:`，不含则直接返回原字符串（或返回空字符串，由调用方判断）。

---

### 🟡-3 `is_ipv4_unsafe_addr` 注释有误导

**file:line**: `src/net_guard_core.rs:21`

```rust
|| a == 0 // 0.0.0.0/8 本网络（std is_unspecified 仅判全 0）
```

**现象**：注释意图是补充 `std::is_unspecified()` 仅匹配 `0.0.0.0` 的不足，覆盖 `0.0.0.0/8`。但 `a == 0` 同时覆盖了 `0.0.0.0`（与 `is_unspecified` 重叠）和 `0.1.2.3`-`0.255.255.254`。重叠无害，但注释应更精确。

**影响面**：🟡 低。逻辑正确，仅注释可能误导维护者认为 `a == 0` 仅匹配 `0.0.0.0`。

**修复方向**：注释改为"`0.x.x.x`（RFC 1700 保留地址，除 `0.0.0.0` 外由 `is_unspecified` 覆盖）"。

---

### 🟡-4 `is_unsafe_ipv6` 未覆盖所有 `::ffff:` 私有地址

**file:line**: `src/net_guard_core.rs:349-366`

```rust
// 检查 IPv4-mapped 回环
if normalized.contains("::ffff:127.0.0.1") || normalized.contains("::ffff:0.0.0.0") {
    return true;
}
// 检查 IPv4-mapped 云元数据
if normalized.contains("::ffff:169.254.169.254") {
    return true;
}
// 检查 ::ffff:0 (maps to 0.0.0.0)
if normalized == "::ffff:0" || normalized.contains("::ffff:0:") {
    return true;
}
// 检查 ::ffff: 零段
if normalized.contains("::ffff:0:0") {
    return true;
}
```

**现象**：`is_unsafe_ipv6` 仅显式检查了 `::ffff:127.0.0.1`、`::ffff:0.0.0.0`、`::ffff:169.254.169.254`、`::ffff:0` 和 `::ffff:0:0`。**未检查其他 `::ffff:` 私有地址**，如 `::ffff:10.0.0.1`、`::ffff:192.168.1.1`、`::ffff:172.16.0.1`。

**验证门**：
- 反证尝试：grep `is_unsafe_ipv6` 调用链 → `validate_safe_url:82` → `normalize_ipv6` 返回规范化后的 IPv6 → `is_unsafe_ipv6`。
- 测试覆盖：`is_unsafe_ipv6_normalization_blocks_evasion_attempts`（`net_guard_core.rs:436-442`）仅测试 `[::]`、`[::ffff:0]`、`[0::]`、`[0::1]`、`[::ffff:127.0.0.1]`，**未包含 `::ffff:10.0.0.1`**。
- **反证部分失败**：`ipv6_embedded_ipv4` 会提取 `::ffff:10.0.0.1` 中的 `10.0.0.1` 并交给 `check_ipv4`（`net_guard_core.rs:142`），但 `validate_safe_url` 的调用顺序是 `is_unsafe_ipv6` **先于** `ipv6_embedded_ipv4`（`net_guard.rs:82-105`），若 `is_unsafe_ipv6` 返回 `false`，`ipv6_embedded_ipv4` 才会被调用。因此 `::ffff:10.0.0.1` **实际会被拦截**（通过 `ipv6_embedded_ipv4` + `check_ipv4` 路径），但 `is_unsafe_ipv6` 本身的覆盖是不完整的。

**影响面**：🟡 低。`ipv6_embedded_ipv4` 兜底覆盖了所有 `::ffff:` 私有地址，但依赖调用顺序。若未来有人重构 `validate_safe_url` 并移除 `ipv6_embedded_ipv4` 调用，`is_unsafe_ipv6` 的漏洞就会被直接暴露。

**修复方向**：在 `is_unsafe_ipv6` 中增加通用 `::ffff:` 检查：
```rust
if normalized.starts_with("::ffff:") {
    if let Some(true) = check_ipv4(&normalized[7..]) {
        return true;
    }
}
```

---

### 🟡-5 `validate_db_host` 对 IPv6 直接放行，不做 DNS 解析

**file:line**: `src/net_guard.rs:274-276`

```rust
// 2. IPv6 特殊处理（规范化 + IPv4 映射地址检查）
if host.contains(':') {
    let normalized = normalize_ipv6(host);
    if is_unsafe_ipv6(&normalized) { ... }
    if is_ipv4_mapped_unsafe(host) { ... }
    // 合法 IPv6 直接放行（文本层已过）
    return Ok(());
}
```

**现象**：当 host 是 IPv6 且文本层检查通过后，`validate_db_host` **直接返回 `Ok(())`，跳过 DNS 解析**。这意味着 IPv6 主机不受 DNS rebinding 防护。

**验证门**：
- 反证尝试：grep `validate_db_host` 调用点 → `mcp/admin/import.rs:225,493`（数据库直连入口）。
- 反证尝试：grep `validate_db_conn_str` 调用点 → `mcp/admin/import.rs:985`（外部表注册）。
- **反证失败，结论保留。**

**影响面**：🟡 低-中。IPv6 数据库直连场景较少（多数云数据库用 IPv4 或 DNS 域名）；若攻击者控制 IPv6 域名的 DNS，可在文本层校验通过后通过 DNS rebinding 将 IPv6 地址切换到内网 IPv6。

**修复方向**：移除 IPv6 提前返回，统一走 DNS 解析路径（与 IPv4 逻辑一致）。

---

## 5. 暂不动 (⚪)

### ⚪-1 `validate_safe_url` 对 `http://` 和 `https://` 的端口处理

`validate_safe_url` 本身不解析端口（端口由 `extract_host` 剥离，`net_guard_core.rs:220-245`）。端口不影响安全判定（SSRF 攻击的是 host，不是端口），当前设计合理。

---

## 6. 系统性观察

### 6.1 防御纵深设计良好

`net_guard` 实现了三层防护：
1. **文本层**（`validate_safe_url` / `is_unsafe_host`）：拦截直接 IP、域名后缀、大小写绕过。
2. **DNS 层**（`resolve_and_validate` / `validate_db_host`）：解析后逐 IP 检查，防 rebinding。
3. **IP Pinning**（`actuate_helpers.rs`）：用解析结果直接连接，消除 DNS TOCTOU。

三层设计符合 SSRF 防护最佳实践。

### 6.2 IPv6 处理复杂但覆盖全面

IPv6 有 8 段压缩、方括号、IPv4 嵌入、IPv4 映射等多种表示。`normalize_ipv6` + `ipv6_embedded_ipv4` + `is_ipv4_mapped_unsafe` 的组合覆盖了主要绕过向量，但代价是逻辑分散在三处，维护者需理解完整调用链才能判断某条路径是否被覆盖。

### 6.3 数据库连接串校验是正确抽象

`extract_db_host` → `validate_db_host` → `validate_db_conn_str` 的抽象层次清晰，`mcp/admin/import.rs` 的三处调用点（preview/execute/register）均正确使用了该抽象。

---

## 7. 优先级矩阵

| 编号 | 严重度 | 影响面 | 修复工作量 | 推荐动作 |
|------|--------|--------|-----------|----------|
| 🟠-1 | 中 | 2 个 reqwest 路径（function call + auto_embed） | 中 | 自定义 reqwest connector 或降级为 TcpStream |
| 🟡-1 | 低 | 无（死代码） | 5 分钟 | 删除或实现 |
| 🟡-2 | 低 | 无（调用链兜底） | 15 分钟 | 防御性修复，防止未来重构暴露 |
| 🟡-3 | 低 | 注释误导 | 2 分钟 | 修正注释 |
| 🟡-4 | 低 | 1 个 IPv6 路径（依赖调用顺序） | 10 分钟 | 增加通用 `::ffff:` 检查 |
| 🟡-5 | 低 | IPv6 数据库直连 | 5 分钟 | 移除 IPv6 提前返回 |

---

## 8. 反证与证据索引

| 结论 | 证据 | 反证尝试 | 结果 |
|------|------|----------|------|
| reqwest IP pinning 无效 | `call.rs:105` / `provider.rs:262` `_safe_addrs` 前缀下划线 | grep `safe_addrs` 后续使用 | 零命中，确认丢弃 |
| `is_numeric_ip_representation` 死代码 | 定义 `net_guard_core.rs:50` | grep 全仓 | 零调用点 |
| `is_unsafe_ipv6` 不完整 | 源码 `net_guard_core.rs:349-366` | 手动枚举 `::ffff:` 私有地址 | `::ffff:10.0.0.1` 不命中，但被 `ipv6_embedded_ipv4` 兜底 |
| `validate_db_host` IPv6 跳过 DNS | `net_guard.rs:274-276` return Ok(()) | grep `validate_db_host` 调用点 | 3 处均为数据库入口，确认无 DNS 检查 |
| `is_ipv4_unsafe_addr` 逻辑正确 | `a == 0` 覆盖 `0/8` | 手动验证 `0.1.2.3` | 正确拦截，注释有误导 |

---

> **审核结论**：`net_guard` 模块安全设计成熟，三层防护纵深合理，fail-closed 一致性好。唯一中风险发现（🟠-1）影响 reqwest 路径的 IP pinning 落地，建议优先修复。其余为低风险代码质量/防御深度问题。
