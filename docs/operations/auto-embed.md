# Auto-Embed — 自动向量嵌入

> 插入文本时自动生成向量——无需手动调用 embedding 模型。

---

## 概述

通常，向量检索需要两步：

```
手动：插入文本 → 外部调用 embedding API → 得到向量 → 写入数据库
```

Auto-Embed 简化为一句话：

```
自动：插入文本 → PKS-DB 自动 embedding → 一起写入
```

---

## 三种 Provider

| Provider | 说明 | 适用场景 |
|----------|------|----------|
| `passthrough`（默认） | 零开销，直接透传已有的向量 | 已有向量的场景 |
| `dummy` | 纯 Rust 实现，简单哈希 embedding | 测试、演示、离线环境 |
| `remote` | 调用远程 API（OpenAI/Cohere 等） | 生产环境，需 `remote-embed` feature |

---

## 启用 Auto-Embed

对话：_"启用自动 embedding，用远程 API"_

```json
{
  "operation": "query",
  "table": "articles",
  "action": "auto_embed_config",
  "data": {
    "provider": "remote",
    "dimension": 768,
    "remote_endpoint": "https://api.openai.com/v1/embeddings"
  }
}
```

### 配置参数

| 参数 | 类型 | 默认 | 说明 |
|------|------|------|------|
| `provider` | string | `"passthrough"` | `"passthrough"` / `"dummy"` / `"remote"` |
| `dimension` | int | 128 | 输出向量维度 |
| `remote_endpoint` | string | — | 远程 API 地址（remote 模式必填） |

---

## 查看当前配置

对话：_"查看当前 embedding 配置"_

```json
{
  "operation": "query",
  "table": "articles",
  "action": "auto_embed_status"
}
```

**响应**：

```json
{
  "enabled": true,
  "provider": "remote",
  "dimension": 768,
  "remote_endpoint": "https://api.openai.com/v1/embeddings"
}
```

---

## 使用效果

启用后，插入文本自动生成向量：

```json
// 不需要手动提供 vector 字段
{
  "operation": "insert",
  "table": "articles",
  "data": {
    "title": "PKS-DB 入门指南",
    "content": "PKS-DB 是一个 AI 原生嵌入式数据库..."
  }
}
```

**引擎自动执行**：

```
content → AutoEmbedManager → RemoteProvider.embed() → 向量[0.12, 0.34, ...]
                                                              ↓
                                                      与行数据一起写入
```

---

## 性能特征

| Provider | 延迟 | 特点 |
|----------|------|------|
| passthrough | 0 | 透传，无开销 |
| dummy | <1ms | 纯本地，确定性输出 |
| remote | API 延迟 | 最高质量，需网络 |

---

## 当前状态

✅ **Complete** — 三种 Provider 均已实现。配置和查询均可操作。
