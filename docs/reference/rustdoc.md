# Rust API 文档（rustdoc）

> PKS-DB 源码内置 rustdoc，可通过 `cargo doc` 自动生成。

---

## 本地生成

```bash
cd pks-db
cargo doc --open
```

这会在浏览器中打开本地 rustdoc 页面，包含：

- 所有公开模块的 API 文档
- 结构体、枚举、函数的类型签名
- 代码示例和文档注释

---

## 在线文档

发布到 crates.io 后，可访问：

```
https://docs.rs/pks-db
```

docs.rs 会自动为每个版本生成和托管 rustdoc 文档。

---

## rustdoc 覆盖范围

PKS-DB 的 rustdoc 覆盖：

| 模块 | 内容 |
|------|------|
| `pksdb` | 主 crate 入口 |
| `pksdb::protocol` | DSQP 操作枚举、请求/响应结构 |
| `pksdb::executor` | 执行器，全部 10+ 操作模块 |
| `pksdb::storage` | 存储引擎接口（Bitcask、Columnar、DiskANN 等） |
| `pksdb::search` | 检索引擎接口（HNSW、BM25、RRF 等） |
| `pksdb::mcp` | MCP Server 实现 |

---

## 与本文档的关系

| 本文档（DSQP API 参考） | rustdoc |
|--------------------------|---------|
| 面向用户，对话式示例 | 面向开发者，类型签名 |
| 操作使用指南 | 函数/结构体定义 |
| JSON 格式示例 | Rust 代码示例 |

两者互补——本文档告诉你**怎么用**，rustdoc 告诉你**类型细节**。
