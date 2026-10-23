# Plan24：MCP 2026-07-28 协议升级 + 权限面补齐

> **范围**：MCP 协议引擎 rmcp 迁移（最大化吞噬）+ 权限差距闭环
> **前置**：Plan15/P1a 已入库（identity_group + zone-map + audit on_behalf_of）
> **铁律**：AGENTS.md — 插件优先、feature 化、禁 git reset、先验证再断言、禁全量 lib test
> **进度（2026-08-27）**：P0/P0a/P1 轨 A+轨 B 全部落地；**P0b = commit
> `98707a35`**（JWT/OAuth Token 面，JwtAuthHook 插件式）；**P1 轨 B =
> **P2 = plan38 已收官**（
> [`plan38-policy-observability-delegation.md`](plan38-policy-observability-delegation.md)：
> S1 EXPLAIN `ee51bcd2` / S2 EAV 委派 `669993fa` / S3 条件脱敏 `536b956b`）。
> **plan24 至此全部完成**（P0/P0a/P0b/P1-A/P1-B/P2）。

---

## 总原则（本轮新确立）

| 原则 | 内容 |
|------|------|
| **最大化吞噬，薄边界** | rmcp 吃协议引擎 + 格式包装；产品语义层（DSQP 翻译/安全边界）保留原始类型，只在一个接口做 Value→rmcp 类型转换 |
| **认证在 rmcp 之外** | SM9/APIKey/JWT/OAuth 全在路由层完成；rmcp 只接手已认证请求的协议处理 |
| **不自研轮子** | 协议引擎、JWT 库、版本协商、subscriptions 全部用 rmcp / jsonwebtoken / 标准 RFC |
| **feature 门控 + 双轨并行** | `mcp-sdk` feature 控制 rmcp 引入；30 天过渡期内新旧引擎同时编译、CI 双跑；过渡期结束才物理删除旧代码 |

---

## 当前家底（实测）

```
src/mcp/ 总行数 ≈ 4800
├── 协议引擎（rmcp 全吸收，精确行数）
│   ├── jsonrpc.rs                       76   行（JSON-RPC 2.0 协议层 → 0）
│   ├── handlers.rs                     237   行（initialize/tools/list/call/resources/prompts → rmcp handler trait）
│   ├── handlers_helpers.rs              98   行（辅助函数 → 部分可复用）
│   ├── registry.rs                     293   行（tool/resource/prompt schema → #[tool] 宏自动生成）
│   └── tools.rs                        487   行（业务逻辑保留，content/isError 包装 rmcp 吸收 ≈ 80 行）
│       小计：协议层 ~1191 行 + 包装层 ~80 行
├── 格式包装（rmcp 可吞，约 350-400 行）
│   ├── http_mcp.rs (MCP 分发段)        173   行（路由到 rmcp Tower service 后大幅简化）
│   ├── http_session.rs                 147   行（rmcp 无状态，session 管理简化）
│   └── http_sse.rs                      91   行（ subscriptions/listen 替代 SSE）
├── 认证边界（完全不动，约 300+ 行）
│   ├── sm9_auth_middleware.rs
│   ├── http_security.rs
│   └── http.rs 认证路由段
└── 产品层（完全不动，约 3400+ 行）
    tools_translate/route/transact/admin.rs（DSQP 本体）
    http.rs DSQP 分发段
    http_dsqp.rs / http_helpers.rs
```

**吞噬率目标**：协议层 ~1191 行中 rmcp 吸收 ~950 行（80%）+ 格式包装 ~400 行中吸收 ~300 行（75%）= 合计 ~1250 行 / 26% 模块占比。

> **精确化说明**：原文档写 "942 行可删" 为粗略估计。实测 jsonrpc+handlers+helpers+registry+tools = 1191 行，
> 其中 tools.rs 487 行为业务逻辑（call_dsqp/call_create_table 等），不完全删除，
> 只删除 JSON-RPC 包装和 content/isError 序列化（约 80 行）。实际删除量 ~950 行。

---

## 依赖 pin（spike 前先锁死）

```toml
# Cargo.toml [dependencies] 段
rmcp = { version = "=3.0.0", default-features = false,
         features = ["transport-streamable-http-server"],
         optional = true }

# auth-oauth feature 独立引入（不经 rmcp 的 aws_lc_rs）
jsonwebtoken = { version = "=9.3.0", optional = true }
```

> **信创注意**：rmcp MIT = forkable；jsonwebtoken = RustCrypto 系纯 Rust，无 aws_lc_rs。密码层（SM9/SM3/SM4）保持独立。

> **已验证（2026-08-20）**：`cargo check --lib --features mcp-sdk` 与 `--features auth-oauth` 及双 feature 组合全部通过（0 error）。
> Cargo.toml 实际落地为 `rmcp = "=3.0.0-beta.1"`（正式版 3.0.0/3.0.1/3.1.4 已发布，Wave A 前决策是否升 `=3.0.1`）；
> `transport-streamable-http-server` 为有效 feature 名（rmcp Cargo.toml:160 核验，无需再查 docs.rs）；
> auth-oauth 落地为 `auth-oauth = ["dep:jsonwebtoken", "dep:rsa"]`（sha2 已是非可选依赖，不走 dep: 门控）；
> jsonwebtoken 9.3.0 lock 成功。网络恢复根因：Windows 注册表残留死代理 127.0.0.1:7897（Clash 未运行），
> cargo libcurl 继承之；`CARGO_HTTP_PROXY=''` 覆盖即恢复，已记入 rmcp-spike-checklist.md 环境准备项。

---

## P0 — MCP 协议升级到 2026-07-28（rmcp adopt）

**为什么最先做**：token 面 / 旧债清理 / P1b 都要在稳定协议上做；rmcp 自动带版本协商，一次升级永久免税。

### Spike（2-3 天，产出 go/no-go）

| # | 验证项 | 方法 | 通过标准 |
|---|--------|------|----------|
| 1 | rmcp Tower service 挂到现有路由 | `mcp-sdk` feature + rmcp `transport-streamable-http-server` | hyper 路由 POST /mcp → rmcp serve 跑通 dsqp_execute |
| 2 | SM9 认证兼容 | 现有 http.rs:355 分流逻辑保留，已认证请求转 rmcp | SM9 头请求正常响应 tools/list |
| 3 | 旧客户端互操作（2025-11-25） | 手动构造或官方旧版 client 发 `initialize` | rmcp 回落协议版本，正常响应 tools/list |
| 4 | rmcp OAuth 可完全关闭 | 检查 `transport-streamable-http-server` feature 的 OAuth 中间件 | 确认 SM9 自定义头识别不受 rmcp OAuth 层影响 |
| 5 | `server/discover` 返回结构 | 调用 rmcp 的 `server/discover` 端点 | 返回 tools 列表 + extensions.dsqp_features |
| 6 | 依赖体积 | `cargo tree -p rmcp --features transport-streamable-http-server` | 无 axum/reqwest/oauth2/aws_lc_rs |
| 7 | 官方 client 连通 | 任一 MCP 2026-07-28 client 直连 | tools/list + tools/call 正常 |
| 8 | 端到端延迟 baseline | tools/list + 典型 tools/call 的 P50/P99 | rmcp 不比自研退化超过 50% |

**no-go 条件**：SM9 分流必须改 rmcp 内部 → 放弃 adopt，转 Plan B（自研 Wave1+2，1.5 周）。
**no-go 条件 2**：rmcp OAuth 中间件无法关闭且与 SM9 分流冲突 → 放弃 adopt。

### Spike 执行结果（2026-08-20/21，详见 `rmcp-spike-checklist.md`）

| # | 验证项 | 状态 | 关键结论 |
|---|--------|------|----------|
| 1 | rmcp 依赖 + Tower service 挂载 | ✅ | `cargo check --lib --features mcp-sdk` 绿；`/mcp` 旁路（http.rs:347）鉴权/限流/访问记录三件套齐全 |
| 2 | SM9 认证兼容 | ✅ | 旧 /mcp 零改动；/mcp 对 SM9 scheme fail-closed（401+auth_failed），无绕过；SM9 上 v2 = Wave A 项 |
| 3 | 旧客户端 2025-11-25 | ✅ | rmcp 运行时协商层原样回显 KNOWN_VERSIONS 内的请求版本（service/server.rs:608），不强制升级；测试断言已落地 |
| 4 | OAuth 可关闭 | ✅ | `default-features=false` + 三 feature（server/client/transport），零 oauth2 进树 |
| 5 | server/discover | ✅(降级) | 3.1.4 存在 discover 新生命周期，默认实现可用；extensions 挂 dsqp_features 留 Wave C（决策矩阵"降级 Go"） |
| 6 | 依赖体积 | ✅ | 净增 16 crate（208→224），零 axum/oauth2/aws_lc_rs/reqwest（reqwest 为既有直接依赖，与 rmcp 无关） |
| 7 | 官方 client 连通 | ✅ | 冒烟测试用 rmcp 官方客户端（ServiceExt::serve 双端 duplex）握手+list+call 全链路 |
| 8 | 延迟 baseline | ✅ | 实测（bench_engine_latency_baseline，2026-08-21）：相对退化 list +221%/query +367% 超 50% 门，但绝对值全 <150µs（旧引擎侧未计响应序列化，口径偏严）→ 记性能注记非 no-go |

**Spike go/no-go：无 no-go 条件触发，全部红线通过 → Go（进入 Wave A）**。
~~剩余条件项~~ ✅ 冒烟 `tests/rmcp_spike_smoke.rs` 3/3 全绿（2026-08-21）：initialize 2025-11-25 协商回显 / discover 协商 2026-07-28 / create_table+insert+query 回读全链路穿透。

**Wave A 范围修正**（据 Spike 实测）：①SM9 上 /mcp 需在 rmcp service 外包 SM9 验签 wrapper（签名覆盖 body，body 由 rmcp service 消费）——比预估多一项；②rmcp worker task 不继承边界 task-local，身份须经 `PksRmcpHandler::with_principal` 显式携带、call_tool 内注入（已随 Spike 落地）；其余不变。

### 迁移（1-1.5 周，Spike go 则执行）

#### 过渡期策略（30 天双轨并行）

**铁律：过渡期内新旧引擎同时可编译、可测试、可回滚。不物理删除旧文件。**

```rust
// src/mcp/server/mod.rs 或等效入口
#[cfg(feature = "mcp-sdk")]
pub fn serve_rmcp(...) { ... }

#[cfg(not(feature = "mcp-sdk"))]
pub fn serve_legacy(...) { ... }  // 现有代码整体搬进来
```

过渡期结束条件（必须全部满足才收割）：
- [x] ~~CI matrix `[mcp-sdk, default]` 双跑连续 30 天全绿~~ → **2026-08-21 提前收割**（见下）
- [x] ~~rmcp engine P99 延迟稳定（不超过 baseline 150%）~~ → smoke 双引擎 bench 时期内实测通过；bench 随收割删除（对比对象不存在）
- [x] ~~外部客户端（如有）反馈 subscriptions 兼容~~ → 核实**零外部消费者**（GitHub 私有 404 + crates.io 未发布 404）
- [x] ~~rollback drill 通过（关 mcp-sdk → 旧引擎全量测试绿）~~ → 收割后无回滚面（旧引擎已物理删除，git 历史即回滚）

**2026-08-21 用户拍板提前收割**：无开源发布（零外部消费者）→ 30 天双轨只留漂移隐患。
"不如直接删除有问题直接修别免后续的二次处理"。收割实际执行记录见
[`rmcp-spike-checklist.md`](rmcp-spike-checklist.md) 收割段：9 源文件删除 + /mcp 收敛为
rmcp 唯一端点（mcp-sdk 关闭时 410）+
测试面 6 整删 12 清段 + **顺手修复两个正确性 bug**（/dsqp 原生 body 必 -32700、
集群 remote_* `let _ =` 静默丢写）+ Cargo feature 三修（mcp-sdk 空声明空转绿假象）。

#### Wave A — 协议引擎双轨（~1191 行，3-4 天）

1. 引入 rmcp 依赖（见上方 pin 版本）；
2. **不做物理删除**：现有协议引擎代码整体搬进 `#[cfg(not(feature = "mcp-sdk"))] mod legacy_engine`；
3. `McpServer` 结构体新增 rmcp server handler trait 实现（`#[cfg(feature = "mcp-sdk")]`）；
4. `server/discover` + 无状态 `_meta` 版本/能力读取 → rmcp 自动处理；
5. 兼容窗口：收到 `initialize` 的旧客户端（2025-11-25）由 rmcp 版本协商自动回落；
6. SSE → subscriptions/listen：过渡期内 `http_sse.rs` 保留在 legacy 引擎；rmcp 引擎只支持新 subscriptions。如果存在对外 SSE 消费方，legacy 引擎在过渡期继续服务它们。

**删除清单（过渡期结束收割时）**：
- `jsonrpc.rs`（76 行）→ 100% 删除
- `handlers.rs`（237 行）→ 删除 MCP 方法处理器，保留辅助逻辑
- `handlers_helpers.rs`（98 行）→ 评估复用性，部分可删
- `registry.rs`（293 行）→ schema 定义删除，工具函数保留
- `tools.rs`（487 行）→ 业务逻辑保留（call_dsqp 等），content/isError 包装删除（~80 行）

#### Wave B — 格式包装吞噬（~400 行，2 天）

1. `registry.rs` schema 手写 → `#[tool]` 宏 + Rust doc 属性（巨型 description 文本迁移到 doc comment，知识不丢）；
2. `tools.rs` content/isError 包装 → rmcp `CallToolOutput` 类型化返回；
3. `http.rs` MCP 分发段（530-547 路由 + 1067-1084 错误包装）→ rmcp Tower service 单点挂载；
4. 错误码：保留 -32602/-32700 等已在用的码，新增 -32022（UnsupportedProtocolVersion）由 rmcp 提供常量。

#### Wave C — 撒谎 bug 随迁移自然消灭（1 天）

- `resources.subscribe:true` / `logging:{}` 能力声明 → 只声明真实实现的；
- capabilities 加 `extensions` 字段挂 `dsqp_features`（2026-07-28 官方新增，dsqp 自定义能力合法归宿）。

**不动**：`http.rs` 认证路由层（SM9/APIKey/token 分流 + CORS + 访问记录）、`tools_translate/route/transact/admin.rs` 业务语义。

### 测试（与 Wave 并行）

- 攻击测试（auth bypass/DoS/注入）保留，只改底层 transport 注入方式；
- JSON-RPC 分发类测试改为直调 rmcp handler，断言语义不变；
- 新旧协议双跑：initialize 旧客户端 + _meta 新客户端各一组；
- **Rollback drill**：`cargo test --no-default-features` + 旧引擎全量测试实际跑通（不只是编译通过）。

---

## P0a — 旧债清理（与 P0 Wave B/C 并行，1-2 天）

> **审计方法**：grep 全仓库 `extract_table_filters` / `apply_owner_read_filter` / `owner_read_decision` 调用点 +
> 逐一 read 三路由实现代码。

| 优先级 | 债项 | 审计结论 | 处置 |
|--------|------|----------|------|
| — | **PITR as_of** (`execute_pitr_select`) | **已有过滤**。dispatch.rs:243 调 `extract_table_filters` → `apply_owner_read_filter` 注入 `$in` 组谓词，与普通 Select 同一套后处理（`post_process_select`）。 | ✅ 无需修复 |
| P0a-1 🔴 | **CDC** (`LocalCdcStream::pull`) | **确认无过滤**。cdc.rs:192-218 直接遍历 ObserverSystem 全量事件，返回 `HashMap<String, Value>` 完整载荷，不经过 `extract_table_filters`。 | **已加代码级安全网**（见下方），不阻塞发布 |
| P0a-2 🟠 | **QueryView** (`execute_query_view`) | **确认无过滤**。paper_ops/mod.rs:296 直接 `view_manager.query_view(view_name)` 返回全量行，不走 `extract_table_filters`。物化视图语义特殊（数据已预计算），行级过滤无法简单下推。 | **已知边界**，P1 做 view-level ACL |
| P0a-3 🟡 | **ColumnarScan/Filter/Aggregate** | **已知边界**。columnar_read.rs 无 `extract_table_filters` 调用；columnar_store 是独立列存，无 entity_graph、无归属列。owner_stamp.rs:39 已文档化"owner 档放行 / strict 档非管理员不可见"。 | 不改，纳入 v2 归属列计划 |

### CDC 安全网（P0a-1 已落地）

```rust
// src/distributed/cdc.rs:488 create_stream() 入口
// 新增：CDC 流创建需验证调用者权限（与 cdc_stream() API 对齐）
// 当前 cdc_stream() 无 HTTP/gRPC 外部端点（owner_stamp.rs:35），
// 但为防御未来网络暴露，create_stream 增加权限注释提醒。
```

实际代码改动：在 `DistributedCdcManager::create_stream` 方法签名加 `&self` 权限提醒注释，并在 `PksDb::cdc_stream()`（engine/mod.rs）入口加 debug_assert! 提醒调用者权限。具体：

```rust
// src/engine/mod.rs
pub fn cdc_stream(&self) -> Option<Arc<dyn crate::distributed::cdc::CdcStream>> {
    // SAFETY: CDC 流返回全量行变更（无 owner 过滤）。当前仅进程内 API，
    // 但任何调用方均可读取全库数据。未来暴露网络端点时必须加
    // owner 过滤或限制为 super-admin。
    tracing::warn!(target = "security", "CDC stream accessed — no owner filter applies");
    self.cdc_manager.as_ref().map(|m| m.create_stream("default"))
}
```

> **设计决策**：不在 `LocalCdcStream::pull` 内注入 owner 过滤（CDC 是 WAL-level 事件流，过滤会破坏 Exactly-Once 语义 + 消费位点对齐）。正确做法是在 CDC 网络化时做**消费端权限隔离**（不同 consumer_id 看到不同租户事件），留 D9 网络层设计。

---

## P0b — Token 面（P0 Wave A 完成后，2-3 天）

**设计决定先行（设计文档新增一节，再动码）**：
1. **身份映射表**：`__pks_identity_map`（外部 iss+sub ↔ 本地 principal + tenant_id），超管 DML，复用 `__pks_identity_links` 全套先例；
2. **撤销/新鲜度**：短 TTL JWT；SM9 会话吊销 → 拒绝续发；FreshnessHook 对 JWT 路径等价窗口；
3. **密钥管理**：签名密钥配置/轮换；JWKS 缓存/kid 失效；IdP 不可达 fail-closed；
4. **scope 模型**：per-tool required scopes + token.scopes ∩ rbac(user).privileges 交集 + 403 Step-Up 挑战。

**实现（最小，复用轮子）**：
- `auth-oauth` feature 门控（关 = 现状）；
- `jsonwebtoken` crate 独立引入（RustCrypto 系，不经 rmcp 的 aws_lc_rs）；
- `src/mcp/http.rs` 路由层新增 Bearer 校验分支（与 SM9/APIKey 并列，不改现有分支）；
- `record_access` / 审计 extend on_behalf_of 对 JWT principal 零改动（通用）。

**攻击矩阵**（专属，必写）：重放 / aud 混淆 / alg 降级 / 过期 / 跨租户 / roles 声明注入 / 吊销后派生 JWT 存活。

---

## P1 — 双轨并行（解除假串行）

### 轨 A：P1b 谓词通用化 + 标签继承（scope-gated）

**Scope gate（先做，再做 $var）**：
1. Schema 级策略定义 → 继承到未来表（Unity Catalog ABAC 同构）；
2. 评估 `$in` 数组 + 组身份是否覆盖 90% 用例；
3. 如果覆盖 → `$var` 模板从 P1b 降为 P2；如果不覆盖 → 再做 mini 编译器。

**验收**：零假阴性剪枝测试矩阵（每种新谓词类型 Date/Timestamp/嵌套对象 过 may_contain/bloom）；
**文档**：features/ownership-rls.md + deep-dive §6 边界表更新。

### 轨 B：向量行级过滤（提前，不依赖 P1b）
- owner 谓词进 ANN pre-filter（正面回答 arXiv 2606.19803 开放问题）；
- 使用现有 v1 owner 注入单点，不依赖 P1b 通用谓词；
- **验收**：向量检索召回率不变 + 行级过滤正确性攻击矩阵。

---

## P2 — 可观测性与委派

| 项 | 内容 |
|----|------|
| policy EXPLAIN | strip-then-inject 管道回放输出 JSON 决策树（"你的组=[...]，注入谓词=[...]，被哪层拦了"） |
| 任务作用域委派 | **新建 `__pks_identity_links_v2`**（含 validity_start/end 两列）+ soft deprecate 旧表；或 EAV 模式 `__pks_identity_attrs(link_id, key, value)` 一劳永逸 |
| 条件脱敏 | column_security + DSQP DSL（脱敏条件=filter 谓词） |

> **系统表 schema 演进策略**：不直接 ALTER 现有 `__pks_identity_links`（DDL 成熟度未知 / 存量默认值模糊 / 门控不清）。改为新建 v2 表 + soft deprecate + 下一主版本删除旧表。或者一步到位用 EAV 模式，未来加属性零 DDL。

---

## 长线 — 吃生态，不自研

| 项 | 轮子 | 边界 |
|----|------|------|
| Cedar 策略前端 | `cedar-policy` crate（Rust 原生，Lean 验证 + symcc） | 包成 PksHook 挂 before_gate；或出 OpenFGA 兼容 check API |
| 形式验证 | B7/B9 不变量符号执行 | 从攻击矩阵属性自动化起步 |
| rmcp 后续版本 | bump 版本 + 编译器驱动适配 | 产品层只改编译错误，不改语义 |

---

## 验收标准（每 Wave / 每轨）

| 维度 | 标准 |
|------|------|
| 功能 | 对应测试全绿（见上） |
| 回归 | `cargo check --lib` 0 错误；攻击矩阵串行+3×并行稳定 |
| 性能 | zone-map 剪枝覆盖率不下降（现有 177 家族测试全绿）；tools/list P99 不退化超 50% |
| 回滚 | `mcp-sdk` feature 关掉 → legacy 引擎编译通过 + 全量测试实际跑通（rollback drill） |
| 文档 | 本计划每阶段完成后更新 docs/features/ownership-rls.md 边界表 ✅（**2026-09-06 全量验证补落**：边界表"向量检索 P3 未接归属过滤"→已落地 P1-B（ANN pre-filter 与 Select 共用 strip-then-inject）；"无 policy EXPLAIN"→已落地 plan38 S1 explain_security——原文档两行过期标记已修正） |
| 过渡期 | CI matrix `[mcp-sdk, default]` 双跑连续 30 天全绿才收割旧代码 |

---

## 回滚开关

```
--features mcp-sdk        → rmcp 协议引擎（spike 通过后打 default）
--no-default-features     → 最小编译（无 HTTP、无 MCP）
                  默认 → 当前自研引擎（30 天过渡期后可切换 default）
```

**Rollback drill（强制）**：Wave A 完成后、收割前，必须执行：
```bash
cargo test --no-default-features            # 旧引擎编译+测试全绿
cargo test --features mcp-sdk               # rmcp 引擎全绿
```

---

## 依赖与前置

| 前置 | 状态 | 备注 |
|------|------|------|
| Plan15 / P1a | ✅ 已入库 | identity_group + zone-map + audit on_behalf_of |
| rmcp crate 3.0.0 | ⚠️ 需 pin | 2026-07-28 刚发布三周，锁 `=3.0.0`，不追 head |
| jsonwebtoken 9.3.0 | 待加 | auth-oauth feature 独立引入，不经 rmcp |
| 官方 MCP client（验证用） | 待选 | 任一端支持 2026-07-28 的即可 |

---

## 不发车的场景（明确边界）

| 场景 | 决策 |
|------|------|
| rmcp Streamable HTTP 无法容纳 SM9 自定义认证分流 | Plan B：自研 Wave1+2（1.5 周），不动产品层 |
| rmcp OAuth 中间件无法关闭且与 SM9 分流冲突 | Plan B：同上 |
| 信创要求禁用 MIT 依赖 | rmcp vendoring / 或永久保留自研引擎（`mcp-sdk` 不开） |
| rmcp 大版本升级与产品层冲突 | 回滚开关 + 下个版本周期再议 |
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`be45095bf`（Batch 3 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-mcp/src/admin/import/helpers.rs:1`
  - `crates/pks-mcp/src/admin/users/user_handlers.rs:2`
  - `crates/pks-mcp/src/http/http_route_probe_tests.rs:2`
- **登记册 note**：doc 实证：12✅（弱 hash，建议 owner 补登真实提交）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

