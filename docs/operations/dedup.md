# 向量去重（Dedup）

> 基于 OPH (One Permutation Hashing) 的文本去重。插入前检测近似重复内容。

---

## 概述

PKS-DB 使用 OPH sketch 实现高效的文本近似去重。相比 MinHash，OPH 只用 1 个哈希函数代替 k 个，空间效率提升 k 倍。

```
MinHash: k 个哈希函数 → k × O(n) 空间
OPH:     1 个哈希函数 + k 个区间 → O(n) 空间（k 倍节省）
```

---

## 检测重复

对话：_"检查这段文本是否与 articles 表已有内容重复"_

```json
{
  "operation": "query",
  "table": "articles",
  "action": "dedup_check",
  "query_text": "PKS-DB 是一个 AI 原生嵌入式数据库，由 PointEnd 开发。",
  "dedup_threshold": 0.8
}
```

**响应**：

```json
{
  "doc_id": 42,
  "table": "articles",
  "is_duplicate": true,
  "duplicate_of": 17
}
```

## 查找近似重复

```json
{
  "operation": "query",
  "table": "articles",
  "action": "dedup_find",
  "query_text": "PKS-DB 是 Rust 编写的嵌入式数据库",
  "top_k": 5,
  "dedup_threshold": 0.7
}
```

**响应**：

```json
{
  "data": [
    {"doc_id": 17, "score": 0.92, "similarity": "jaccard"},
    {"doc_id": 42, "score": 0.85, "similarity": "jaccard"}
  ]
}
```

---

## 配置参数

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `num_bins` | 128 | OPH 桶数，影响精度和空间 |
| `shingle_size` | 3 | 字符级 n-gram（中文建议 2-3） |
| `threshold` | 0.8 | Jaccard 相似度阈值 |
| `dedup_threshold` | 0.8 | 请求级阈值覆盖 |

---

## 使用场景

| 场景 | threshold 建议 |
|------|---------------|
| 新闻去重 | 0.85-0.9（高精度） |
| 评论反垃圾 | 0.7-0.8（中等） |
| 论文查重 | 0.6-0.7（低阈值，捕获改写） |

---

## 当前状态

✅ **Complete** — OPH sketch 生成、Jaccard 估计、check（重复检测）和 find（近似重复检索）均已实现。

---

## 论文基础

- One Permutation Hashing for Efficient Search and Learning (SIGMOD 2025, Rutgers University)
