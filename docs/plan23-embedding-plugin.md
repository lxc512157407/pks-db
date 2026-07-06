# Plan 23: Embedding 插件系统实现

## 目标

实现 Embedding 插件系统，支持多种向量化服务（云厂商、AI 框架、本地模型），让用户可以选择使用插件自动向量化或自己向量化。

---

## 架构设计

```
┌─────────────────────────────────────────────────────────────┐
│                       PKS-DB 核心                           │
│  ┌─────────┐  ┌─────────┐  ┌─────────┐                     │
│  │ 存储    │  │ 索引    │  │ 搜索    │                     │
│  │ Vec<f32>│  │ HNSW    │  │ 相似度  │                     │
│  └─────────┘  └─────────┘  └─────────┘                     │
└─────────────────────────────────────────────────────────────┘
                         │
                         │ 可选插件
                         ▼
┌─────────────────────────────────────────────────────────────┐
│                  Embedding 插件生态                          │
├─────────────────────────────────────────────────────────────┤
│  ┌──────────────┐  ┌──────────────┐  ┌──────────────┐      │
│  │  云厂商 API   │  │  AI 框架     │  │  本地模型    │      │
│  ├──────────────┤  ├──────────────┤  ├──────────────┤      │
│  │ • Cohere     │  │ • LlamaIndex │  │ • Ollama     │      │
│  │ • 阿里通义   │  │ • LangChain  │  │ • LocalAI    │      │
│  │ • 火山引擎   │  │ • Haystack   │  │ • HuggingFace│      │
│  │ • 智谱 AI    │  │              │  │              │      │
│  │ • OpenAI     │  │              │  │              │      │
│  │ • 腾讯混元   │  │              │  │              │      │
│  │ • Silicon    │  │              │  │              │      │
│  │   Flow       │  │              │  │              │      │
│  └──────────────┘  └──────────────┘  └──────────────┘      │
└─────────────────────────────────────────────────────────────┘
```

---

## 已完成的工作

### 1. 插件系统扩展

**文件**: `src/plugin/types.rs`
- 新增 `PluginCategory::Embedding` 枚举变体
- 更新 `is_valid_plugin_name` 函数，添加 "embedding" 到有效分类列表

### 2. Embedding 插件 trait 定义

**文件**: `src/plugin/embedding.rs`
- `ContentType` 枚举：Text, Image, Audio, Video, Document
- `EmbeddingPlugin` trait：
  - `supported_content_types()` - 支持的内容类型
  - `embed(content, content_type)` - 向量化单条内容
  - `embed_batch(contents, content_type)` - 批量向量化
  - `dimension(content_type)` - 向量维度
  - `supports(content_type)` - 是否支持指定内容类型
- `EmbeddingPluginConfig` 结构体：插件配置

### 3. Plugin trait 扩展

**文件**: `src/plugin/registry.rs`
- 添加 `as_embedding_plugin()` 方法，返回 `Option<&dyn EmbeddingPlugin>`

### 4. 插件实现（骨架）

**目录**: `src/plugin/embedding_impl/`

| 文件 | 插件 | 支持类型 | API 地址 |
|------|------|----------|----------|
| `cohere.rs` | Cohere | Text, Image | https://api.cohere.com/v1/embed |
| `tongyi.rs` | 阿里通义 | Text, Image, Audio, Video | https://dashscope.aliyuncs.com/api/v1/services/embeddings |
| `volcengine.rs` | 火山引擎 | Text, Image | https://ark.cn-beijing.volces.com/api/v3/embeddings |
| `zhipu.rs` | 智谱 AI | Text | https://open.bigmodel.cn/api/paas/v4/embeddings |
| `openai.rs` | OpenAI | Text | https://api.openai.com/v1/embeddings |
| `ollama.rs` | Ollama | Text, Image | http://localhost:11434/api/embeddings |

### 5. 测试

**文件**: `tests/embedding_plugin_tests.rs`
- 9 个测试全部通过
- 测试内容类型解析、插件创建、插件注册

---

## 待实现的工作

### Phase 1: 实现 API 调用逻辑

每个插件的 `embed()` 方法目前是 TODO 占位，需要实现实际的 HTTP 调用。

#### 1.1 Cohere 插件

```rust
// POST https://api.cohere.com/v1/embed
// Headers: Authorization: Bearer {api_key}
// Body:
{
    "texts": ["text content"],  // 文本向量化
    // 或
    "images": ["https://example.com/image.jpg"],  // 图片向量化
    "model": "embed-english-v3.0",
    "input_type": "search_document"
}
```

#### 1.2 阿里通义插件

```rust
// POST https://dashscope.aliyuncs.com/api/v1/services/embeddings/text-embedding
// Headers: Authorization: Bearer {api_key}
// Body:
{
    "model": "text-embedding-v3",
    "input": {"texts": ["text content"]},
    "parameters": {"dimension": 1024}
}

// 图片/音频/视频向量化：
// POST https://dashscope.aliyuncs.com/api/v1/services/embeddings/multimodal-embedding
{
    "model": "multimodal-embedding-v1",
    "input": {"image": "https://example.com/image.jpg"}
}
```

#### 1.3 火山引擎插件

```rust
// POST https://ark.cn-beijing.volces.com/api/v3/embeddings
// Headers: Authorization: Bearer {api_key}
// Body:
{
    "model": "doubao-embedding",
    "input": ["text content"]
}

// 图片向量化：
{
    "model": "doubao-embedding-vision",
    "input": {"image": "https://example.com/image.jpg"}
}
```

#### 1.4 智谱 AI 插件

```rust
// POST https://open.bigmodel.cn/api/paas/v4/embeddings
// Headers: Authorization: Bearer {api_key}
// Body:
{
    "model": "embedding-3",
    "input": ["text content"]
}
```

#### 1.5 OpenAI 插件

```rust
// POST https://api.openai.com/v1/embeddings
// Headers: Authorization: Bearer {api_key}
// Body:
{
    "model": "text-embedding-3-small",
    "input": ["text content"]
}
```

#### 1.6 Ollama 插件

```rust
// POST http://localhost:11434/api/embeddings
// Body:
{
    "model": "nomic-embed-text",
    "prompt": "text content"
}

// 图片向量化：
{
    "model": "llava",
    "prompt": "describe this image",
    "images": ["base64_encoded_image"]
}
```

### Phase 2: 集成到配置系统

**文件**: `src/config/mod.rs`, `examples/pks.toml`

```toml
[embed]
provider = "passthrough"  # 默认不使用插件

[embed.plugin]
enabled = false  # 默认关闭
provider = "cohere"

[embed.plugin.cohere]
api_key = ""
text_model = "embed-english-v3.0"
image_model = "embed-english-v3.0"

[embed.plugin.tongyi]
api_key = ""
text_model = "text-embedding-v3"
image_model = "multimodal-embedding-v1"
audio_model = "qwen-audio"
video_model = "qwen-vl"

[embed.plugin.volcengine]
api_key = ""
text_model = "doubao-embedding"
image_model = "doubao-embedding-vision"

[embed.plugin.zhipu]
api_key = ""
text_model = "embedding-3"

[embed.plugin.openai]
api_key = ""
text_model = "text-embedding-3-small"

[embed.plugin.ollama]
endpoint = "http://localhost:11434"
text_model = "nomic-embed-text"
image_model = "llava"
```

### Phase 3: 扩展 DSQP 协议

**文件**: `src/protocol/request.rs`

在 `DsqpRequest` 中添加 `vectorize_fields` 字段：

```rust
pub struct DsqpRequest {
    // ... 现有字段 ...
    
    /// 向量化字段配置
    /// key: 字段名
    /// value: 内容类型（text, image, audio, video, document）
    #[serde(default)]
    pub vectorize_fields: Option<HashMap<String, String>>,
}
```

### Phase 4: 修改 insert 逻辑

**文件**: `src/executor/utils.rs`

在 `auto_embed_if_needed` 中支持 `vectorize_fields`：

```rust
pub(super) fn auto_embed_if_needed(&self, table: &str, data: &mut HashMap<String, Value>) {
    // 检查是否配置了 vectorize_fields
    if let Some(ref vectorize_fields) = req.vectorize_fields {
        // 使用插件进行向量化
        for (field, content_type_str) in vectorize_fields {
            if let Some(content_type) = ContentType::from_str(content_type_str) {
                if let Some(content) = data.get(field).and_then(|v| v.as_str()) {
                    // 获取插件
                    if let Some(plugin) = self.get_embedding_plugin() {
                        match plugin.embed(content, content_type) {
                            Ok(vector) => {
                                data.insert(format!("$vector_{}", field), Value::Array(...));
                            }
                            Err(e) => {
                                tracing::warn!("向量化失败: {}", e);
                            }
                        }
                    }
                }
            }
        }
    } else {
        // 现有的文本向量化逻辑
        // ...
    }
}
```

### Phase 5: 添加更多插件

#### 5.1 腾讯混元插件

```rust
// POST https://api.hunyuan.cloud.tencent.com/v1/embeddings
// Headers: Authorization: Bearer {api_key}
{
    "model": "hunyuan-embedding",
    "input": ["text content"]
}
```

#### 5.2 Silicon Flow 插件

```rust
// POST https://api.siliconflow.cn/v1/embeddings
// Headers: Authorization: Bearer {api_key}
{
    "model": "BAAI/bge-large-zh-v1.5",
    "input": ["text content"]
}
```

#### 5.3 LlamaIndex 插件

```rust
// 通过 Python 调用 LlamaIndex
// 需要实现 Python-Rust 互操作
```

#### 5.4 LangChain 插件

```rust
// 通过 Python 调用 LangChain
// 需要实现 Python-Rust 互操作
```

---

## 插件能力矩阵

| 插件 | Text | Image | Audio | Video | Document | 离线 | 状态 |
|------|------|-------|-------|-------|----------|------|------|
| **Cohere** | ✅ | ✅ | ❌ | ❌ | ❌ | ❌ | 骨架 |
| **阿里通义** | ✅ | ✅ | ✅ | ✅ | ❌ | ❌ | 骨架 |
| **火山引擎** | ✅ | ✅ | ❌ | ❌ | ❌ | ❌ | 骨架 |
| **智谱 AI** | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ | 骨架 |
| **OpenAI** | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ | 骨架 |
| **Ollama** | ✅ | ✅ | ❌ | ❌ | ❌ | ✅ | 骨架 |
| **腾讯混元** | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ | 待实现 |
| **Silicon Flow** | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ | 待实现 |
| **LlamaIndex** | ✅ | ✅ | ❌ | ❌ | ✅ | ❌ | 待实现 |
| **LangChain** | ✅ | ✅ | ❌ | ❌ | ✅ | ❌ | 待实现 |

---

## 文件清单

### 已创建

| 文件 | 说明 |
|------|------|
| `src/plugin/embedding.rs` | Embedding 插件 trait 定义 |
| `src/plugin/embedding_impl/mod.rs` | 插件实现模块导出 |
| `src/plugin/embedding_impl/cohere.rs` | Cohere 插件骨架 |
| `src/plugin/embedding_impl/tongyi.rs` | 阿里通义插件骨架 |
| `src/plugin/embedding_impl/volcengine.rs` | 火山引擎插件骨架 |
| `src/plugin/embedding_impl/zhipu.rs` | 智谱 AI 插件骨架 |
| `src/plugin/embedding_impl/openai.rs` | OpenAI 插件骨架 |
| `src/plugin/embedding_impl/ollama.rs` | Ollama 插件骨架 |
| `tests/embedding_plugin_tests.rs` | 插件系统测试 |

### 已修改

| 文件 | 修改内容 |
|------|----------|
| `src/plugin/types.rs` | 新增 `PluginCategory::Embedding` |
| `src/plugin/registry.rs` | 添加 `as_embedding_plugin()` 方法 |
| `src/plugin/mod.rs` | 导出新模块 |

### 待修改

| 文件 | 修改内容 |
|------|----------|
| `src/config/mod.rs` | 添加 `[embed.plugin]` 配置解析 |
| `src/protocol/request.rs` | 添加 `vectorize_fields` 字段 |
| `src/executor/utils.rs` | 支持插件向量化 |
| `examples/pks.toml` | 添加插件配置示例 |

---

## 设计原则

1. **数据库核心只负责存储和搜索向量**
   - 不关心向量是怎么生成的
   - 接受任意维度的 `Vec<f32>`

2. **插件负责向量化**
   - 用户可以选择使用插件或自己向量化
   - 插件支持多种内容类型（文本、图片、音频、视频、文档）

3. **遵循现有插件系统**
   - 命名格式：`<category>:<vendor>.<name>`
   - 注册方式：`PluginRegistry::register()`
   - 分类体系：`PluginCategory::Embedding`

4. **灵活性**
   - 用户可以自己向量化（传入 `$vector`）
   - 用户可以使用插件自动向量化
   - 用户可以使用 LlamaIndex/LangChain 进行文档解析

---

## 使用示例

### 方式 1：使用插件自动向量化

```json
{
    "operation": "insert",
    "table": "images",
    "data": {
        "url": "https://example.com/photo.jpg",
        "description": "一张风景照"
    },
    "vectorize_fields": {
        "url": "image",
        "description": "text"
    }
}
```

### 方式 2：用户自己向量化

```json
{
    "operation": "insert",
    "table": "images",
    "data": {
        "url": "https://example.com/photo.jpg",
        "$vector": [0.1, 0.2, ...]
    }
}
```

### 方式 3：混合使用

```json
{
    "operation": "insert",
    "table": "documents",
    "data": {
        "title": "文档标题",
        "content": "文档内容",
        "pdf_url": "https://example.com/doc.pdf"
    },
    "vectorize_fields": {
        "title": "text",
        "content": "text"
    }
}
```

---

## 总结

**核心理念**：
- 数据库核心只负责存储和搜索向量
- 插件提供向量化能力，支持云厂商、AI 框架、本地模型
- 用户可以选择使用插件或自己向量化

**当前状态**：
- ✅ 插件系统扩展完成
- ✅ Embedding 插件 trait 定义完成
- ✅ 6 个插件骨架实现完成
- ✅ 测试通过

**待实现**：
- ⬜ 各插件的 API 调用逻辑
- ⬜ 配置系统集成
- ⬜ DSQP 协议扩展
- ⬜ insert 逻辑修改
- ⬜ 更多插件（腾讯混元、Silicon Flow、LlamaIndex、LangChain）
