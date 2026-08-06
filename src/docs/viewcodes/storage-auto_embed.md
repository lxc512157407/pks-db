# storage/auto_embed 模块审核报告

> 审核日期：2026-08-07
> 审核人：ZCode
> 依据：AUDIT-SOP.md
> 范围：`src/storage/auto_embed/` 全部 6 个生产文件（mod.rs/config.rs/manager.rs/presets.rs/provider.rs/plugin_adapter.rs）
> 前置：plugin.md §🟠-4 已记录 `RemoteProvider::call_remote_api` 硬编码 OpenAI 响应格式；本报告补齐 auto_embed 模块整体审核
> **100% 源码复核：2026-08-07 完成 — 全部 2 项 findings 经 Read + grep 验证，0 项推翻；"保留勿动" 5 项全部验证准确**

---

## 1. 模块概况

| 文件 | 行数 | 核心职责 | 生产接线 |
|------|------|----------|----------|
| `mod.rs` | 33 | 模块导出 + 3 种 Provider 路由 | `PksConfig::embed` + `AutoEmbedManager` |
| `config.rs` | 121 | `EmbedConfig` + `create_manager` 工厂 | `engine/config.rs:18-50` |
| `manager.rs` | 105 | `AutoEmbedManager` 统一接口 | `executor/utils.rs` + `engine/config.rs` |
| `presets.rs` | 457 | `EmbedPreset` 枚举 + 14 种远程服务预设配置 + `EmbedGlobalConfig` | `PksConfig.embed` + `engine/config.rs` |
| `provider.rs` | 367 | `EmbeddingProvider` trait + `Passthrough/Dummy/Remote` 实现 | `AutoEmbedManager` + `plugin_adapter.rs` |
| `plugin_adapter.rs` | 42 | `EmbeddingPlugin` → `EmbeddingProvider` 适配 | `plugin/registry.rs` 插件系统 |

---

## 2. 保留勿动

| 组件 | file:line | 为什么是对的 |
|------|-----------|-------------|
| `EmbeddingProvider::embed` 返回 `Result<Vec<f32>, String>` | `provider.rs:23` | B127 修复后远程失败必须传播，禁止 panic/静默降级 |
| `RemoteProvider` SSRF 防护 | `provider.rs:260-262` | `resolve_and_validate` + redirect Policy::none，堵 DNS rebinding + redirect SSRF |
| `EmbedServiceConfig` 凭据脱敏 | `presets.rs:232-271` | `#[serde(skip_serializing)]` + Debug 输出 `<redacted>` |
| `DUMMY_PROVIDER_SALT` 固定常量 | `provider.rs:90` | 🔴-2 修复：跨重启确定性哈希，防止持久化向量索引静默损坏 |
| `AutoEmbedManager::embed` 维度校验 | `manager.rs:42-56` | provider 失败传播 + 维度不匹配返回 `ValidationError` |

---

## 3. 审计发现

### 🟡-1 `EmbedGlobalConfig::get_service_config` 不完整匹配，qwen/hunyuan/siliconflow/xiaomi 静默回退 Dummy

**file:line**: `presets.rs:444-456`

```rust
pub fn get_service_config(&self, provider: &str) -> Option<EmbedServiceConfig> {
    match provider {
        "zhipu" => self.zhipu.clone(),
        "tongyi" => self.tongyi.clone(),
        "moonshot" => self.moonshot.clone(),
        "baidu" => self.baidu.clone(),
        "ollama" => self.ollama.clone(),
        "localai" => self.localai.clone(),
        "openai" => self.openai.clone(),
        "cohere" => self.cohere.clone(),
        _ => None,
    }
}
```

**现象**：`EmbedPreset::from_str` 支持 15 种 preset（含 `Qwen/Hunyuan/SiliconFlow/Xiaomi`），但 `get_service_config` 仅匹配 8 种。用户配置 `provider = "qwen"` 时：
1. `engine/config.rs:22` `EmbedPreset::from_str("qwen")` → `Ok(Qwen)`
2. 走 `_ =>` 分支 → `embed_config.get_service_config("qwen")` → `None`
3. `engine/config.rs:44-48` 触发 `tracing::warn!("初始化向量服务 qwen 失败: ..., 使用 Dummy")`
4. 静默回退到 `DummyProvider`（哈希嵌入，非语义）

**验证门**：
- `grep "get_service_config" src/` → 仅 `engine/config.rs:33` 一处生产调用
- `grep "Qwen" src/storage/auto_embed/presets.rs` → `EmbedPreset::Qwen` 有 `default_config()`（:100-109），端点 `dashscope.aliyuncs.com` 与 Tongyi 相同
- 反证：配置 `provider = "qwen"` 确实会触发 `_ => None` 分支 → 回退 Dummy

**影响面**：🟡 中。用户配置 `qwen`/`hunyuan`/`siliconflow`/`xiaomi` 时，预期是远程语义嵌入，实际得到哈希嵌入。不 crash，但违背用户意图。

**修复方向**：在 `get_service_config` 中补全 4 个缺失 preset 的映射（可共享 `Tongyi` 配置，因端点相同）。

---

### 🟡-2 `EmbedCache` Mutex 中毒导致缓存永久失效

**file:line**: `provider.rs:159-197`

```rust
struct EmbedCache {
    entries: HashMap<u64, Vec<f32>>,
    order: VecDeque<u64>,
    #[cfg(feature = "remote-embed")]
    capacity: usize,
}

impl EmbedCache {
    fn get(&mut self, hash: u64) -> Option<Vec<f32>> { ... }
    fn insert(&mut self, hash: u64, vec: Vec<f32>) { ... }
}

// RemoteProvider:
pub struct RemoteProvider {
    cache: Mutex<EmbedCache>,
    ...
}

impl EmbeddingProvider for RemoteProvider {
    fn embed(&self, text: &str) -> Result<Vec<f32>, String> {
        let hash = Self::text_hash(text);
        if let Ok(mut cache) = self.cache.lock() {
            if let Some(cached) = cache.get(hash) { return Ok(cached); }
        }
        // call_remote_api ...
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(hash, vec.clone());
        }
        Ok(vec)
    }
}
```

**现象**：`RemoteProvider.cache` 是 `Mutex<EmbedCache>`。若某线程在 `cache.lock()` 后 panic（如 `call_remote_api` 返回 Err 但处理逻辑有 bug），Mutex 进入 poisoned 状态。后续所有线程的 `embed()` 调用：
- `self.cache.lock()` → `Err(PoisonError)`
- `if let Ok(mut cache)` 跳过缓存读写
- 每次 `embed()` 直接走远程 HTTP 请求

**验证门**：
- `grep "Mutex<EmbedCache>" src/` → 仅 `provider.rs:225`
- `grep "cache.lock()" src/storage/auto_embed/provider.rs` → 两处（:317 + :328），均用 `if let Ok`  swallowing poison error
- 反证：`call_remote_api` 返回 `Result`，当前实现无 panic 路径。但 Rust 中任何 `unwrap()`/`expect()`/索引越界/除法 by zero 都可能在 `embed()` 内部 panic

**影响面**：🟡 低。当前 `call_remote_api` 无显式 panic 路径，但 Mutex 中毒是 latent risk。一旦发生，所有后续嵌入请求走远程 API，性能退化 + 可能触发 rate limit。

**修复方向**：
- 方案 A（推荐）：`self.cache.lock().unwrap_or_else(|e| e.into_inner())` 主动恢复中毒锁，保证缓存继续工作
- 方案 B：`parking_lot::Mutex` 不中毒（项目已依赖 parking_lot）

---

### 无 🔴/🟠 发现

- `RemoteProvider::call_remote_api` 硬编码 OpenAI 响应格式已在 `plugin.md 🟠-4` 记录，本报告不重复
- `DummyProvider::hash_to_vector` 每维度分配 `to_le_bytes()` 有微小分配开销，但非 correctness 问题
- `EmbedConfig::create_manager` 对未知 `provider_type` 返回错误（B129 修复），正确

---

## 4. 系统性观察

1. **auto_embed 模块接线完整**：`mod.rs` → `manager.rs` → `provider.rs` 三层分离清晰；`plugin_adapter.rs` 桥接 `plugin/embedding_impl`；`engine/config.rs` 是唯一起点。
2. **presets.rs 是配置热点**：14 种远程服务端点 + 凭据脱敏 + `EmbedGlobalConfig` 多服务字段，维护者需同步更新 `EmbedPreset`、`RemoteProviderConfig::default_config`、`EmbedGlobalConfig` 结构体、`get_service_config` 四个点（🟡-1 即为不同步的后果）。

---

## 5. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟡-1 get_service_config 缺失 4 preset | 中 | 低（补 4 行 match arm） | 中 | 确认 qwen/hunyuan/siliconflow/xiaomi 是否共享 tongyi 配置 |
| 🟡-2 EmbedCache Mutex 中毒 | 低 | 低（2 处 `unwrap_or_else`） | 低 | 无 |

---

## 6. 反证尝试记录

| 结论 | file:line | 反证动作 | 结果 |
|------|-----------|----------|------|
| 🟡-1 | `presets.rs:444-456` | `grep get_service_config` → 仅 engine/config.rs:33 调用；配置 `provider="qwen"` 确实走 `_ => None` → 回退 Dummy | 反证成功 |
| 🟡-2 | `provider.rs:225` | `grep "Mutex<EmbedCache>"` → 仅一处；`call_remote_api` 无显式 panic 路径 | 反证部分成功（latent risk） |
| 无 🔴 | `provider.rs:257-309` | `call_remote_api` 全路径 `?` 传播，无 unwrap/expect | 反证成功 |
| 无 🔴 | `manager.rs:42-56` | `embed()` 返回 `PksResult`，调用方必须处理 | 反证成功 |

---

## 附：100% 源码复核详细记录

> 2026-08-07 逐项 Read + grep 验证

| 检查项 | 源码位置 | 验证结果 |
|--------|----------|----------|
| `EmbedPreset` 枚举 | `presets.rs:12-43` | 15 个 variant（非报告所称 16） |
| `FromStr` 实现 | `presets.rs:45-67` | 支持中英文别名，qwen/hunyuan/siliconflow/xiaomi 均有映射 |
| `get_service_config` | `presets.rs:444-456` | 仅 8 个 match arm，缺 qwen/hunyuan/siliconflow/xiaomi |
| `engine/config.rs` 调用 | `engine/config.rs:33` | 唯一生产调用点，传入 `embed_config.provider` 原始字符串 |
| `Mutex<EmbedCache>` | `provider.rs:225` | std::sync::Mutex，非 parking_lot（会中毒） |
| cache.lock() 调用点 | `provider.rs:317, 328` | 两处均用 `if let Ok`  swallow poison |
| `call_remote_api` panic 路径 | `provider.rs:257-309` | 全路径 `?` / `match`，无 unwrap/expect/panic |
| cache 锁持有期间 | `provider.rs:317-320, 328-329` | HTTP 调用在锁外；insert 仅 HashMap 操作，不 panic |
| `embed_batch` 默认实现 | `provider.rs:26-28` | RemoteProvider 未覆盖，逐条调用 `embed()` |
| DUMMY_PROVIDER_SALT | `provider.rs:90` | 固定常量，跨重启确定性 |
| SSRF 防护 | `provider.rs:260-262, 244` | resolve_and_validate + Policy::none() |
| 凭据脱敏 | `presets.rs:232-271` | api_key/secret_key skip_serializing + Debug redacted |

---

## 7. AUDIT-SOP 快速核查

```
[✓] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> RemoteProvider::embed 有 LRU 缓存，但无 generation fence（缓存无版本号，远程向量不可变故无 stale 风险）

[✓] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化逻辑（EmbedCache 纯内存）

[✓] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> embed_batch 支持攒批，但单文本 embed 无流式（语义上单文本无需流式）

[✓] 所有存储 key 的哈希强吗?
    -> text_hash 用 FNV-1a（非加密哈希），但对缓存 key 足够；DUMMY_PROVIDER_SALT 防跨实例指纹一致

[✓] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> EmbedCache 用 Mutex 保护，但无版本号（🟡-2）

[✓] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[✓] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 6 文件均有生产调用方

[✓] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> provider.rs 注释 "A4: 禁跟随重定向" 与 Policy::none() 一致；"B127: 禁止静默降级" 与 Err 传播一致
```

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/auto_embed/{mod,manager,provider,presets,plugin_adapter}.rs` + grep 全仓调用点
- **结论**: 🟡-1 `get_service_config` 缺 4 preset CONFIRMED（`presets.rs:444-456` 仅 8 match arm）；🟡-2 `EmbedCache` Mutex 中毒 latent risk CONFIRMED（`provider.rs:225` std::sync::Mutex + `if let Ok` swallow）
- **订正**: 无

---
