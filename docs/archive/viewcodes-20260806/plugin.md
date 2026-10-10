# plugin 模块审计报告

> 依据 `AUDIT-SOP.md` §6 模板编写
> 审核日期：2026-08-06
> 审核范围：`F:\datachain\pks-db\src\plugin\` 全部非测试文件（mod.rs, embedding.rs, embedding_impl/*, index.rs, index_impl/rtree.rs, observability.rs, optimizer.rs, protocol.rs, registry.rs, security.rs, storage.rs, types.rs）

## 0. 范围与基线

| 文件 | 行数 | 职责 |
|------|------|------|
| `mod.rs` | 64 | 模块导出 + test 模块声明 |
| `embedding.rs` | 115 | EmbeddingPlugin trait + ContentType + Config |
| `embedding_impl/mod.rs` | 21 | 子模块导出 |
| `embedding_impl/cohere.rs` | 176 | Cohere Embed v3 插件 |
| `embedding_impl/ollama.rs` | 184 | Ollama 本地插件 |
| `embedding_impl/openai.rs` | 119 | OpenAI Embedding 插件 |
| `embedding_impl/response_parse.rs` | 79 | 各 provider JSON 响应纯函数解析 |
| `embedding_impl/tongyi.rs` | 287 | 阿里通义千问插件 |
| `embedding_impl/volcengine.rs` | 168 | 火山引擎方舟插件 |
| `embedding_impl/zhipu.rs` | 114 | 智谱 AI 插件 |
| `index.rs` | 112 | IndexPlugin trait + IndexQuery/IndexHit |
| `index_impl/mod.rs` | 9 | 子模块导出 |
| `index_impl/rtree.rs` | 231 | R-Tree 索引插件实现 |
| `observability.rs` | 13 | ObservabilityPlugin 占位 trait |
| `optimizer.rs` | 13 | QueryOptimizerPlugin 占位 trait |
| `protocol.rs` | 42 | ProtocolPlugin trait + DsqpProtocolPlugin |
| `registry.rs` | 414 | PluginRegistry 注册中心 |
| `security.rs` | 44 | SecurityPlugin + SmCryptoPlugin + SecurityPolicyPlugin |
| `storage.rs` | 116 | StorageEnginePlugin trait + Bitcask/Pax 插件 |
| `types.rs` | 98 | PluginCategory + RegistryError + 名称校验 |

**基线声明**：本次审核以代码最新版本为准。已存在的 audit-reports/12-plugin.md 中的 🔴-1（parse_cohere cargo-mutants 残留）和 🟠-1（`_config` 标识符不匹配）已在当前版本中修复，不重复列入。

## 1. 保留勿动（经典组件）

以下组件在当前范围内设计清晰、实现合理，无需改动：

- **`Plugin` trait + 多态能力查询** (`registry.rs:21-51`)：`as_storage_engine` / `as_embedding_plugin` / `as_index_plugin` 的 trait object 下行设计合理，允许一个插件声明多重能力。
- **`PluginRegistry` 锁中毒恢复** (`registry.rs:240-344`)：所有读路径统一采用 `match read() { Ok(p) => p, Err(poisoned) => poisoned.into_inner() }` 模式，正确释放污染状态；写路径（`register`/`unregister`）映射为 `RegistryError::LockPoisoned`，避免在中毒锁上继续写。读写策略对称合理。
- **`is_local_loopback_endpoint`** (`ollama.rs:13-18`)：已从易被绕过的 `starts_with` 前缀匹配修复为 URL authority host 精确提取，正确识别 `localhost` / `127.0.0.1`。
- **`RTreeIndexPlugin::build` 类型守卫** (`rtree.rs:81-95`)：对 `TypedColumn` 非 Point/Rect 类型立即返回 `StorageError`，避免后续 downcast panic。
- **`extract_f32_array` 空向量检查** (`response_parse.rs:19-21`)：当全部元素非数字时返回明确错误，避免生成零维向量。
- **`is_valid_plugin_name` 格式校验** (`types.rs:65-97`)：手工解析三段式 `<category>:<vendor>.<name>` 并校验 snake_case，避免引入 regex 依赖的同时保证名称规范。

## 2. 必须修（🔴）

当前版本无 🔴 发现。旧版报告中的 `parse_cohere`  cargo-mutants 残留（🔴-1）已在 `response_parse.rs:38-46` 恢复为真实路径解析；`from_config(_config)` 编译错误（🟠-1）已统一修正为 `config`。

## 3. 应该修（🟠）

### 🟠-1：embedding 响应解析静默截断向量

**类别**：1（逻辑错误：部分数据丢失）

**位置**：
- `response_parse.rs:13-22` (`extract_f32_array`)
- `cohere.rs:122,172` (`parse_cohere` 调用点)
- `ollama.rs:132,180` (`parse_ollama` 调用点)
- `openai.rs:115` (`parse_data_embedding` 调用点)
- `tongyi.rs:144,191,237,283` (`parse_tongyi` 调用点)
- `volcengine.rs:118,164` (`parse_data_embedding` 调用点)
- `zhipu.rs:110` (`parse_data_embedding` 调用点)

**现象**：
`extract_f32_array` 使用 `filter_map(|v| v.as_f64())` 将 JSON 数组中的非数字元素**静默丢弃**。若 provider 返回 `[0.5, "error_string", 0.7]`，结果变为 `[0.5, 0.7]`，维度从 3 降为 2。下游 KNN / 相似度计算将基于不完整向量产生错误结果，且无任何错误信号。

函数仅在 `vec.is_empty()` 时返回错误（全部非数字），因此部分截断路径完全静默。

**验证**：
- 所有 6 个 provider 的 `embed_text` / `embed_image` 方法在 `resp.json()` 后直接调用对应 `parse_*` 函数，未对 JSON 元素类型做任何断言。
- `embedding_plugin_response_parse_tests.rs` 仅测试全数字 / 全空 / 路径错误，未测试“部分非数字”场景。

**修复建议**：
1. 在 `extract_f32_array` 中增加严格模式：检测到非 f64 元素时返回 `Err("响应包含非数字元素")`，或
2. 在解析后断言输出向量维度与插件 `dimension()` 一致（需传递 expected_dim 参数）。

---

### 🟠-2：IndexQuery 双字段优先级未文档化导致静默忽略

**类别**：1（逻辑错误：查询条件被静默丢弃）

**位置**：
- `index.rs:27-38` (`IndexQuery` 定义)
- `rtree.rs:112-115` (`search` 分支)

**现象**：
`IndexQuery` 允许 `query_mbr` 与 `query_point` 同时为 `Some`。但 `RTreeIndexPlugin::search` 按 `if let Some(rect) = query.query_mbr { ... } else if let Some(point) = query.query_point { ... }` 顺序匹配，**永远优先执行窗口查询，完全忽略 point/top_k/radius**。

`IndexQuery` 文档未声明此优先级，调用方可能期望“同时按矩形和点查询取并集”或其他组合语义。

**修复建议**：
1. 在 `IndexQuery` 文档中明确标注“`query_mbr` 与 `query_point` 互斥，同时设置时仅 `query_mbr` 生效”，或
2. 将 `IndexQuery` 改为枚举（tagged union），编译期强制互斥。

---

### 🟠-3：Cohere 图片模型默认值与文本模型相同

**类别**：1（逻辑错误：复制粘贴导致配置错误）

**位置**：
- `cohere.rs:29-37` (`from_config`)

**代码**：
```rust
text_model: config.text_model.clone().unwrap_or_else(|| "embed-english-v3.0".into()),
image_model: config.image_model.clone().unwrap_or_else(|| "embed-english-v3.0".into()),
```

**现象**：
`text_model` 与 `image_model` 的默认回退值均为 `"embed-english-v3.0"`。代码为两者分别声明字段、分别传参（`cohere.rs:94-98` 文本用 `text_model`，`cohere.rs:144-148` 图片用 `image_model`），说明作者意识到二者可能不同。但默认值相同意味着：**用户不显式配置 `image_model` 时，图片向量化会使用文本模型名称调用 Cohere API**。若 Cohere 图片嵌入需要不同 model id，此路径将返回 API 错误或错误维度的向量。

**修复建议**：
1. 查阅 Cohere Embed v3 图片模型文档，将 `image_model` 默认值改为正确的 vision model id，或
2. 若当前 Cohere API 确实共用同一 model id，在注释中明确说明“文本与图片模型相同”。

---

### 🟠-4：6 个 embedding 插件 built-but-not-wired，生产路径仅走 OpenAI 格式

**类别**：1（建好但没接线）

**位置**：
- `embedding_impl/` 全部 7 个文件
- `storage/auto_embed/presets.rs` / `storage/auto_embed/provider.rs`（生产向量化路径）

**现象**：
`embedding_impl/` 实现了 Cohere / Ollama / OpenAI / 通义 / 火山引擎 / 智谱 共 6 个 `EmbeddingPlugin`，并配套 `response_parse.rs` 中 4 种专有 JSON 路径解析器。但生产向量化入口 `storage::auto_embed::RemoteProvider::call_remote_api`（`provider.rs:286-292`）**仅识别 OpenAI `data[0].embedding` 格式**，从不调用 `embedding_impl/response_parse.rs` 的 `parse_cohere` / `parse_tongyi` / `parse_ollama`。

核验证据：
- `grep -rn "as_embedding_plugin" src/` 除 `embedding_impl/*` 自身外，零生产调用点。
- `EmbeddingPlugin` trait 的 `embed()` / `embed_batch()` 仅在 `embedding_plugin_tests.rs` 中被调用。

**影响**：
1. 国内模型（通义 / 火山 / 智谱）的专有响应解析器写好但生产不可达，用户无法通过 `auto_embed` 使用这些模型做自动向量化。
2. ~800 行 HTTP / SSRF / API 逻辑维护成本无生产回报。
3. 两套嵌入系统（`plugin/embedding_impl` vs `storage/auto_embed`）并存，未来开发者不确定修改哪个。

**修复方向**：在 `auto_embed/RemoteProvider` 中根据 provider 路由到 `response_parse.rs` 对应解析器，或让 `embedding_impl` 插件实现 `storage::auto_embed::EmbeddingProvider` trait 桥接。

---

### 🟠-5：create_backend 持读锁跨文件 I/O 序列化注册中心

**类别**：2（逻辑对物理没兑现：并发设计意图被阻塞 I/O 抵消）

**位置**：
- `registry.rs:351-359` (`create_memory_backend_by`)
- `registry.rs:376-384` (`create_persistent_backend_by`)

**现象**：
两个方法在 `self.plugins.read()` 获得的读锁保护下，直接调用 `se.create_memory_backend()` / `se.create_persistent_backend(path)`。存储后端创建涉及文件系统扫描（如 `PaxBackend::open_path` 读取 `.pax` 文件 + schema）、内存分配等 I/O 或慢操作。

结果：**在backend创建期间，整个 `PluginRegistry` 的写操作（`register` / `unregister`）被阻塞**。多线程并发启动多个存储后端时，所有注册中心访问串行化，违背 `RwLock` 允许并发读的设计初衷。

**修复建议**：
1. 在读锁内仅做 plugin 查找与 `engine_type` 匹配，克隆 `Arc<dyn StorageEnginePlugin>` 引用后释放锁，再调用 `create_*_backend`，或
2. 将 backend 构造逻辑移出注册中心，由调用方在锁外执行。

## 4. 可以修（🟡）

### 🟡-1：插件名称格式文档遗漏 embedding 分类

**类别**：9（注释欺骗）

**位置**：
- `types.rs:63`（docstring）
- `types.rs:70-78`（`VALID_CATEGORIES` 常量）

**现象**：
`is_valid_plugin_name` 的文档注释写为 `category ∈ {protocol, storage, security, observability, optimizer, index}`，但 `VALID_CATEGORIES` 实际包含 7 项，多了 `"embedding"`。开发者按文档编写插件名校验测试时可能误判 `embedding:xxx` 为非法名称。

**修复建议**：将 docstring 更新为包含 `embedding` 的完整集合，或提取常量到 docstring 引用。

---

### 🟡-2：unregister 锁中毒错误消息复制粘贴

**类别**：1（逻辑错误：错误上下文错误）

**位置**：
- `registry.rs:300-304`

**代码**：
```rust
let mut plugins = self
    .plugins
    .write()
    .map_err(|_| RegistryError::LockPoisoned("rwlock poisoned during register".into()))?;
```

**现象**：
方法名为 `unregister`，但错误消息为 `"rwlock poisoned during register"`。operator 排查问题时会被误导到注册路径而非注销路径。

**修复建议**：将字符串改为 `"rwlock poisoned during unregister"`。

---

### 🟡-3：Ollama embed_image 未校验 image_path 安全性

**类别**：10（注入面：输入未校验）

**位置**：
- `ollama.rs:136-157` (`embed_image` 请求体构造)

**现象**：
`embed_image` 对 `endpoint` 执行 `is_local_loopback_endpoint` 校验（跳过 SSRF），但将用户提供的 `image_path` 直接写入 JSON body `"images": [image_path]`，未校验该字符串是否为恶意文件路径、SSRF 向量或命令注入序列。虽然 Ollama 默认本地服务，但若 endpoint 被配置为远程地址（绕过 localhost 检测），`image_path` 可能成为攻击面。

**缓解因素**：当前插件为 built-but-not-wired（🟠-4），生产不可达。

**修复建议**：在发送前校验 `image_path` 的 scheme/host，或明确文档标注“仅接受本地文件路径”。

## 5. 观察事项（⚪）

### ⚪-1：reqwest::blocking::Client 每次调用新建

**位置**：`cohere.rs:101`, `ollama.rs:112`, `openai.rs:94`, `tongyi.rs:124`, `volcengine.rs:98`, `zhipu.rs:90`

**评估**：6 个 provider 每次 `embed_*` 调用均通过 `Client::builder().timeout(...).build()` 新建 Client。Client 的 `Drop` 会关闭连接池，因此不存在连接泄漏，但每次请求失去 TCP 复用，增加延迟与内核资源消耗。鉴于 built-but-not-wired（🟠-4），当前无实际性能影响。若未来桥接生产路径，应改为插件级共享 Client。

---

### ⚪-2：embed_batch 默认实现在首项错误时短路

**位置**：`embedding.rs:75-84`

**评估**：默认 `embed_batch` 使用 `contents.iter().map(|c| self.embed(c, content_type)).collect()`，`collect()` 对 `Result<Vec<_>, _>` 在首项 `Err` 时短路返回。这是标准 Rust 行为；需要部分结果 + 逐项错误的调用方应自行覆写。当前无调用方依赖部分结果，故不改。

---

### ⚪-3：register 运行期名称校验在写锁外产生误报日志

**位置**：`registry.rs:210-211` / `registry.rs:218`

**评估**：`is_valid_plugin_name` 在 `self.plugins.write()` 之前执行。若另一线程在 validation 与 lock 之间插入了同名插件，当前线程的 `tracing::warn!` 会触发，但后续 `plugins.get` 会发现同名异版本并返回 `NameConflict`。属于误报日志，不影响正确性。严格消除需将校验移入写锁，但会降低并发度。当前可接受。

---

### ⚪-4：IndexQuery.column 在 search 路径中未使用

**位置**：`index.rs:30` / `rtree.rs:98-161`

**评估**：`IndexQuery<'a>` 携带 `column: &'a TypedColumn` 引用，但 `RTreeIndexPlugin::search` 仅使用 `query_mbr` / `query_point` / `top_k` / `radius`，不读取 `column`。该字段 lifetime 强制调用方持有 TypedColumn，但搜索已构建索引时并不需要源列。属于设计冗余，不影响正确性。若未来索引插件需要列统计信息（如直方图），此字段才有意义。

---

### ⚪-5：三个占位 trait 零实现零调用方

**位置**：`observability.rs:9`, `optimizer.rs:9`, `security.rs:40`

**评估**：`ObservabilityPlugin` / `QueryOptimizerPlugin` / `SecurityPolicyPlugin` 仅有 trait 定义，全仓库无 `impl` 块、无动态分发调用点。属于 Tier 1 占位设计，不改。

## 6. 优先级矩阵

| ID | 文件:行 | AUDIT-SOP §3 类别 | 严重度 | 改动量 | 业务影响 | 建议时序 |
|----|---------|-------------------|--------|--------|----------|----------|
| 🟠-1 | `response_parse.rs:13-22` / 6 个调用点 | 1 逻辑错误 | 🟠 中 | 中（严格校验 + 断言） | 向量静默截断 → KNN/相似度错误 | 下一个迭代 |
| 🟠-2 | `index.rs:27-38` / `rtree.rs:112-115` | 1 逻辑错误 | 🟠 中 | 低（文档或改枚举） | 查询条件被静默丢弃 | 下一个迭代 |
| 🟠-3 | `cohere.rs:34-37` | 1 逻辑错误 | 🟠 中 | 低（修正默认值 + 注释） | 图片 API 调用错误 model | 下一个迭代 |
| 🟠-4 | `embedding_impl/` + `storage/auto_embed/` | 1 建好但没接线 | 🟠 中 | 中（桥接两套系统） | 6 个 provider 生产不可达 | Plan 10+ |
| 🟠-5 | `registry.rs:351-359` / `376-384` | 2 逻辑对物理没兑现 | 🟠 中 | 低（提前释放锁） | 注册中心并发度下降 | 下一个迭代 |
| 🟡-1 | `types.rs:63` / `types.rs:70-78` | 9 注释欺骗 | 🟡 低 | 极低（修注释） | 开发者误判合法名称 | 积压处理 |
| 🟡-2 | `registry.rs:304` | 1 逻辑错误 | 🟡 低 | 极低（改字符串） | 排查误导 | 积压处理 |
| 🟡-3 | `ollama.rs:136-157` | 10 注入面 | 🟡 低 | 低（加校验） | 路径注入（latent） | 积压处理 |

## 7. 审核结论

plugin 模块整体架构清晰：`Plugin` trait + `PluginRegistry` 的多态注册中心设计成熟，RwLock 锁中毒恢复、SSRF 校验（Cohere/通义/火山/智谱/OpenAI）、R-Tree 类型守卫等均有细致实现。

本报告未发现新的 🔴 级问题。旧版 audit-reports/12-plugin.md 中的 🔴-1（parse_cohere）与 🟠-1（`_config` 编译错误）已在当前版本修复。

当前剩余 🟠 级问题集中在两类：
1. **embedding 数据通路**（🟠-1 向量截断、🟠-3 模型默认值、🟠-4 双系统未桥接）：直接影响向量化正确性与功能可达性，建议在启用 `remote-embed` feature 前修复。
2. **registry 并发模型**（🟠-5 读锁跨 I/O）：属于性能/并发度隐患，不影响正确性，可在下一个迭代重构。

无 unsafe 代码，内存安全类别干净。
