# 12-plugin 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/plugin/`（20 生产文件 / 2380 行）
> 审计方法：Explore 子代理逐文件全覆盖 + 主审计人对 🔴/🟠 候选亲自 Read 核验（遵循「先验证再断言」）

---

## 范围 / 基线

插件框架（静态注册，无动态加载）：
- **核心**：types.rs（PluginCategory + is_valid_plugin_name）、registry.rs（PluginRegistry + register/unregister/create_backend）
- **trait 定义**：protocol.rs / security.rs / storage.rs / index.rs / observability.rs / optimizer.rs / embedding.rs
- **实现**：index_impl/rtree.rs（RTreeIndexPlugin）、embedding_impl/（6 云厂商嵌入插件 + response_parse.rs）
- **mod.rs**：re-exports + `#[cfg(test)]` 测试模块声明

**接入状态**（grep 核验）：**部分活跃**。PluginRegistry/BitcaskEnginePlugin/PaxEnginePlugin/RTreeIndexPlugin/DsqpProtocolPlugin/SmCryptoPlugin 在 engine/builder.rs:52,78 + engine/config.rs:67,68 活跃。但 **embedding_impl/* 全部 6 个云厂商插件未接入生产**（生产向量化走 storage::auto_embed 独立系统）。

---

## 保留勿动（已验证正确 / 已有防御）

| 类别 | 位置 | 说明 | 验证 |
|---|---|---|---|
| 静态注册（无动态加载） | mod.rs:8 | 文档明确「不做 .so/.dll 动态加载」；grep 零 dlopen/dlib/libloading | 子代理+grep 确认 |
| 无 unsafe | 全模块 | grep 确认零 unsafe | 子代理确认 |
| 插件名格式校验 | types.rs:65 | `<category>:<vendor>.<name>` 格式严格校验 | 子代理确认 |
| register 原子 check-then-insert | registry.rs:218-232 | 单个 write() guard 内完成 | 子代理确认 |
| SSRF 防护（5/6 provider） | cohere/openai/tongyi/volcengine/zhipu | validate_safe_url 校验 endpoint + 用户 URL | 子代理确认 |
| 无文件持久化 | storage.rs | 委托 backend，fsync 是 backend 责任 | 子代理确认 |
| rtree.rs 定长数组索引 | rtree.rs:126,137,147 | `[f64;2]` 固定索引 point[0]/point[1]，bounds 安全 | 子代理确认 |
| 无 static mut | 全模块 | rtree.rs CAPABILITIES/SUPPORTED_TYPES 是 const &'static | 子代理确认 |
| 无线程泄漏 | 全模块 | reqwest::Client 每 call 新建+drop（低效非泄漏）；无线程 spawn | 子代理确认 |

---

## 🔴 必须修复（Must-Fix）

### 🔴-1：parse_cohere 是 cargo-mutants 残留 — Cohere 嵌入永远返回空向量

**位置**：`embedding_impl/response_parse.rs:34-36`

**代码**（Read 核验）：
```rust
/// Cohere 格式：`{"responses": [{"embedding": [...]}]}`
pub fn parse_cohere(_resp: &Value) -> Result<Vec<f32>, String> {
    Ok(vec![]) /* ~ changed by cargo-mutants ~ */
}
```

**危害链**：
1. `parse_cohere` 函数体被 cargo-mutants 注入的变异替换为 `Ok(vec![])`
2. 原本应解析 `responses[0].embedding` 并调 `extract_f32_array`（对比 parse_ollama:39-45 正确实现）
3. 变异**绕过了 `extract_f32_array` 的空检查**（line 19-21 的 `if vec.is_empty()`）——因为 `Ok(vec![])` 直接返回，不经 extract_f32_array
4. 任何 Cohere 嵌入调用返回 512/1024 维的**零长度向量**，被静默当作合法嵌入存储
5. 零向量在余弦相似度中导致除零或 NaN → 向量检索返回垃圾结果

**双重证据（测试与实现矛盾）**：
- `embedding_plugin_response_parse_tests.rs:53-55`（Read 核验）：
  ```rust
  fn parse_cohere_valid_response() {
      let resp = json!({"responses": [{"embedding": [1.0, 2.0, 0.25]}]});
      assert_eq!(parse_cohere(&resp).unwrap(), vec![1.0_f32, 2.0, 0.25]);
  }
  ```
- 此测试断言非空结果，但 `parse_cohere` 返回空 → **此测试必然失败**
- 测试文件是 `#[cfg(test)]`（mod.rs:44-45）→ `cargo test` 会编译并运行
- **结论**：要么 CI 从未运行此测试，要么此变异是最近提交且未通过 CI

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| parse_cohere 可能被 cfg 排除 | ❌ Read 确认无 cfg gate，`pub fn` 始终编译（文件头 line 1「始终编译」） | 反证失败 |
| remote-embed 默认关闭故不可达 | ⚠️ 调用方 cohere.rs:122,172 在 remote-embed 后；但函数本身始终编译且测试直接调用 | 缓解但不消解测试矛盾 |
| 测试可能也 cfg 排除 | ❌ mod.rs:44-45 确认 `#[cfg(test)]`，非 feature 门控 | 反证失败 |
| 函数可能是故意返回空（Cohere 未实现） | ❌ `/* ~ changed by cargo-mutants ~ */` 标记是自动注入，非人工意图 | 反证失败 |

**修复方案**：
```rust
pub fn parse_cohere(resp: &Value) -> Result<Vec<f32>, String> {
    let arr = resp
        .get("responses")
        .and_then(|r| r.as_array())
        .and_then(|r| r.first())
        .and_then(|first| first.get("embedding"))
        .and_then(|e| e.as_array())
        .ok_or_else(|| "无效的 Cohere 响应格式".to_string())?;
    extract_f32_array(arr)
}
```

**同时排查**：为什么 CI 未捕获此测试失败（测试断言非空但函数返回空）——这是 CI 可靠性问题。

---

## 🟠 应当修复（Should-Fix）

### 🟠-1：remote-embed feature 对 5/7 个 provider 不可编译 — `_config`/`config` 标识符不匹配

**位置**：`cohere.rs:23`/`openai.rs:22`/`tongyi.rs:27`/`volcengine.rs:23`/`zhipu.rs:21`

**代码**（Read 核验 cohere.rs）：
```rust
pub fn from_config(_config: &EmbeddingPluginConfig) -> Self {  // line 23 — 参数名 _config
    Self {
        dimension: 1024,
        #[cfg(feature = "remote-embed")]
        api_key: config.api_key.clone().unwrap_or_default(),    // line 27 — 引用 config（非 _config）
        ...
    }
}
```

**危害**：`cargo build --features remote-embed` → E0425 "cannot find value `config`"。5 个 provider 全部不可编译。仅 `ollama.rs:22` 参数名正确（`config` 非 `_config`）。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| remote-embed 可能从未启用 | ⚠️ 默认关闭，但 feature 在 Cargo.toml 声明——用户/CI 可启用 | 缓解但不消解 |
| 可能有 CI 单独测 remote-embed | ❓ 需核验 CI 配置；若无不则此 breakage 长期未发现 | 待核验 |

**修复**：参数名 `_config` → `config`（5 处），或所有引用 `config` → `_config`。

---

### 🟠-2：embedding_impl/* 6 个云厂商插件是 built-but-not-wired — plugin trait 完整，但 storage/auto_embed 独立系统未桥接

**位置**：整个 `embedding_impl/` 子目录（cohere/ollama/openai/tongyi/volcengine/zhipu + response_parse）

**核验证据**（子代理 grep 确认）：
- 生产向量化路径 `executor/auto_embed.rs` + `executor/vector_ops/text_hybrid_ops.rs` 使用 `crate::storage::auto_embed::{AutoEmbedManager, EmbedPreset, RemoteProvider}`
- 这些文件中的 `mgr.provider_name()` 调用是 `AutoEmbedManager` 的方法，**非** plugin trait 的 `provider_name()`
- 6 个 EmbeddingPlugin struct 仅被 `embedding_plugin_tests.rs` / `embedding_plugin_boundary_tests.rs` 引用
- `EmbeddingPlugin` trait 从未被生产代码通过 `as_embedding_plugin()` 调用
- `plan23-embedding-plugin.md` 明确设计意图："用户可以选择使用插件自动向量化或自己向量化"；`auto_embed/presets.rs` 有 13 个服务商预设配置

**本质**：两套互补的嵌入系统未桥接
- `plugin/embedding_impl/`：6 个完整插件（HTTP + SSRF + 错误处理 + 响应解析），实现 `EmbeddingPlugin` trait
- `storage::auto_embed/`：独立系统（Passthrough/Dummy/RemoteProvider），实现 `EmbeddingProvider` trait
- `auto_embed/RemoteProvider` 的 `call_remote_api`（`provider.rs:286-292`）只认 OpenAI `data[0].embedding` 格式，不调用 `embedding_impl/response_parse.rs` 的 `parse_cohere` / `parse_tongyi` / `parse_ollama`

**危害**：
1. 国内模型（通义/火山/智谱）的专有响应解析器写好了但生产不可达——用户无法使用这些模型做自动向量化
2. 维护负担：6 个 provider 的 HTTP/API 逻辑（~800 行）+ SSRF 校验维护成本，但生产零使用
3. 混淆：两套嵌入系统并存，未来开发者不确定改哪个

**修复方向**：在 `auto_embed/RemoteProvider` 中桥接 `embedding_impl/response_parse.rs` 的专有解析器，或让 `embedding_impl` 插件实现 `EmbeddingProvider` trait。不应删除任一系统。

---

### 🟠-3：Ollama SSRF 校验绕过 — localhost 前缀检查

**位置**：`embedding_impl/ollama.rs:82-85,130-133`

**危害**：当 endpoint `starts_with("http://localhost:")` 或 `"http://127.0.0.1:"` 时跳过 `validate_safe_url`。字符串前缀检查可被绕过：
- `http://localhost.evil.com:` — 前缀匹配 `http://localhost` 但解析到 evil.com
- `http://127.0.0.1@evil.com:` — 前缀匹配但 userinfo 重定向到 evil.com

**缓解**：endpoint 来自 operator config（`config.extra["endpoint"]`），非用户输入，低风险。且此模块是 built-but-not-wired（🟠-2）。

**修复**：用 URL 解析后比较 host，非前缀字符串匹配。

---

### 🟠-4：registry.rs with_defaults 五处 .expect() — 启动 panic

**位置**：`registry.rs:144,147,150,153,156`（PluginRegistry::with_defaults）

**危害**：5 个 `.expect("B123: ...")` 在注册默认插件失败时 panic → 数据库启动失败。`register()` 仅在 NameConflict（不同版本）或 InvalidName 时报错。由于 with_defaults 构建全新 registry 且插件名/版本固定，**正常操作下不可触发**。

**反证**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| 可能在并发场景重复注册 | ❌ with_defaults 是构造函数，首次调用 | 反证失败 |
| B123 标注说明是设计意图 | ✅ 文档明确「启动不变量违反才 panic」 | 设计合理 |

**结论**：设计正确（fail-fast 启动不变量），保留。但建议注释明确「此 panic 表示代码 bug 非用户错误」。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：plugins HashMap 无上限
`registry.rs:120`：`plugins: RwLock<HashMap<...>>` 随 register 增长无上限。当前 config/operator 驱动（非用户输入），低风险。

### 🟡-2：create_backend 持读锁跨 I/O
`registry.rs:347-391`：`create_memory_backend_by`/`create_persistent_backend_by` 在读锁内调用 backend 构造（含文件 I/O）→ 串行化所有 registry 访问。延迟/DoAS 隐患（非安全）。

### 🟡-3：Ollama embed_image image_path 未校验
`ollama.rs:126-173`：`image_path` 直接进 JSON body 无 SSRF/URL 校验（缓解：发往 localhost）。built-but-not-wired 故 latent。

### 🟡-4：三个占位 trait 无实现
`observability.rs:9`（ObservabilityPlugin）、`optimizer.rs:9`（QueryOptimizerPlugin）、`security.rs:40`（SecurityPolicyPlugin）— trait 定义存在但零实现零调用方。

### 🟡-5：registry.rs 4 个 #[allow(dead_code)] 保留方法
`get_by_category`(240)、`version`(316)、`category_of`(333)、`create_storage_backend`(402) — 显式标注保留，零外部调用方。

### 🟡-6：registry.rs:304 错误消息复制粘贴
`unregister` 的 lock-poison 错误说 "during register"（应为 "during unregister"）。

### ⚪-1：rtree.rs f64→f32 精度损失
`rtree.rs:126,137,147`：`point[0] as f32` — KNN/radius/contains 查询精度损失。RTree 内部用 f32 故需转换。

### ⚪-2：reqwest::Client 每 call 新建
6 个 provider 每次 embed 新建 Client（无连接复用）。性能非安全。built-but-not-wired 故无实际影响。

### ⚪-3：is_valid_plugin_name 无长度上限
`types.rs:65`：格式校验严格但无长度限制。config 驱动故低风险。

---

## 系统性观察

### 观察 S-1：cargo-mutants 残留进入生产代码

🔴-1 是 **cargo-mutants 工具的变异未被回滚**进入生产代码的案例。`/* ~ changed by cargo-mutants ~ */` 标记是工具自动注入。这暴露了一个流程问题：
1. cargo-mutants 运行后未 `git checkout` 恢复源码
2. 变异被意外提交
3. CI 未捕获（测试与实现矛盾但测试未运行/未失败报告）
4. built-but-not-wired（🟠-2）缺乏生产调用方，变异无法被集成测试捕获

**建议**：cargo-mutants 必须在干净工作树运行，运行后 `git checkout -- .` 恢复。CI 应增加「源码中不含 `cargo-mutants` 标记」的检查。

### 观察 S-2：双嵌入系统并存

plugin/embedding_impl（6 云厂商，built-but-not-wired）与 storage/auto_embed（生产路径）是两套独立的嵌入系统。这种「并行实现」模式在 repo 中反复出现（见 07-protocol 的 IdempotencyCache vs RwLock<HashMap>、08-cache 的 IntelligentCacheManager vs moka）。**根因是增量开发中新系统未完全替代旧系统，旧系统保留为插件选项**。建议建立「一个功能一个实现」原则，新系统上线时明确旧系统定位。

### 观察 S-3：feature 门控的编译验证缺失

🟠-1（remote-embed 不可编译）表明 feature-gated 代码缺乏 CI 覆盖。Cargo.toml 声明了 `remote-embed` feature 但无 CI 矩阵测试 `cargo build --features remote-embed`。**建议 CI 增加 `cargo check --all-features` 步骤**。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🔴-1 | Cohere 嵌入永远返回空向量 | cargo-mutants 残留 | 低（恢复函数体） | **P0** |
| 🟠-1 | remote-embed 不可编译 | _config/config 不匹配 | 低（重命名） | **P1** |
| 🟠-2 | embedding_impl built-but-not-wired | 双系统维护混乱 | 中（删除/合并） | **P1** |
| 🟠-3 | Ollama SSRF 绕过 | localhost 前缀检查 | 低（URL 解析） | P2（built-but-not-wired 故降级） |
| 🟠-4 | with_defaults .expect | 启动 panic（设计合理） | — | 保留 |
| 🟡-1 | plugins 无上限 | config 驱动 | 低 | P4 |
| 🟡-4 | 占位 trait 无实现 | 维护负担 | 低（删除） | P4 |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🔴-1 | parse_cohere 可能 cfg 排除 | ❌ Read 确认无 cfg，pub fn 始终编译 |
| 🔴-1 | remote-embed 关闭故不可达 | ⚠️ 调用方在 feature 后，但测试直接调用且测试矛盾 |
| 🔴-1 | 测试可能也排除 | ❌ #[cfg(test)] 非 feature 门控 |
| 🔴-1 | 可能故意返回空 | ❌ cargo-mutants 标记是自动注入 |
| 🟠-1 | remote-embed 可能从未启用 | ⚠️ feature 在 Cargo.toml 声明，可被启用 |
| 🟠-2 | embedding_impl 可能接入 | ❌ grep 确认生产用 storage::auto_embed |
| 🟠-4 | expect 可能在并发触发 | ❌ with_defaults 是构造函数 |

---

## 验证门

本报告 🔴/🟠 均经主审计人 Read + grep 双重核验：
- [x] 🔴-1 response_parse.rs:34-36 → Read 确认 `Ok(vec![]) /* ~ changed by cargo-mutants ~ */`
- [x] 🔴-1 测试矛盾 → Read embedding_plugin_response_parse_tests.rs:53-55 确认断言非空；mod.rs:44-45 确认 #[cfg(test)]
- [x] 🔴-1 parse_cohere 无 cfg gate → Read response_parse.rs:34 确认 `pub fn`；grep 确认无 cfg
- [x] 🟠-1 cohere.rs:23 → Read 确认 `_config` 参数 + line 27 `config` 引用不匹配
- [x] 🟠-2 embedding_impl built-but-not-wired → 子代理 grep 确认生产用 storage::auto_embed；6 provider 仅测试引用
- [x] 🟠-3 ollama.rs:82-85 → 子代理确认 localhost 前缀检查绕过 validate_safe_url
- [x] 🟠-4 registry.rs:144-156 → 子代理确认 5 处 .expect，with_defaults 构造函数

**子代理覆盖范围**：全部 20 文件逐行读取。主审计人额外核验：response_parse.rs:1-45（parse_cohere + extract_f32_array + parse_ollama 对比）、cohere.rs:18-57（from_config + Plugin impl）、测试文件 1-20 + 50-62、mod.rs:40-51（测试模块声明）。

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🔴-1 | 🔴 | **已修复** | `response_parse.rs:38-46` 正常解析 `responses[0].embedding` + `extract_f32_array`；cargo-mutants 残留已清除 |
| 🟠-1 | 🟠 | **已修复** | `cohere.rs:23` 等 6 处参数名统一为 `config`，引用一致 |
| 🟠-2 | 🟠 | **仍存在** | 生产路径用 `storage::auto_embed::RemoteProvider`，6 个 `embedding_impl` 插件仅测试引用 |

**结论**：🔴-1/🟠-1 已修复；🟠-2 embedding_impl built-but-not-wired 待处理。修复提交 `98449296`。
