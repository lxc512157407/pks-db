# PKS-DB 常见问题 FAQ

> **完整版 FAQ（含可折叠交互、平台特定提示等）请查阅 [文档站 FAQ](docs/faq.md)**。
> 以下为精简版，覆盖最常见问题。

---

## 通用问题

### PKS-DB 是什么？

PKS-DB 是一款 **AI Agent 原生嵌入式数据库**，用纯 Rust 编写。直接执行 **DSQP** 声明式 JSON 指令，不经过 SQL 解析层，零 SQL 注入风险。内置 Bitcask 存储引擎、HNSW 向量检索、BM25 全文检索、RRF 混合搜索、Saga 事务、SM4-GCM 国密加密等能力。

**一句话**：让 AI Agent 用 JSON 安全地操作数据，不需要拼 SQL。

### 需要独立部署数据库服务吗？

**不需要。** PKS-DB 是嵌入式数据库，直接嵌入应用程序进程内调用。

- Rust：`PksDb::open_memory()?` 一行代码即用
- Python：`PksDb()` 一行代码即用

没有服务端进程、没有连接池、没有网络开销。

### PKS-DB 是开源的吗？

是的，使用 **Apache-2.0** 许可证。

### PKS-DB 支持 SQL 吗？

**不直接支持 SQL。** PKS-DB 使用 DSQP（结构化 JSON）作为查询接口。SQL 到 DSQP 的映射：`SELECT` → `"operation": "select"`，`INSERT` → `"operation": "insert"`。

---

## 密码学

### 支持哪些国密算法？

| 算法 | 标准 | 用途 |
|------|------|------|
| SM2 | GB/T 32918 | 非对称签名 / 公钥加密 |
| SM3 | GB/T 32905 | 密码哈希 |
| SM4 | GB/T 32907 | 对称加密（SM4-GCM） |
| SM9 | GM/T 0044 | 标识密码 IBE |

### 密码学实现是常量时间的吗？

是的。关键安全路径使用 `subtle` crate（`ConstantTimeEq`）、`zeroize` crate（内存清零）、`crypto-bigint` safegcd（模逆）。CI 集成 dudect 时序泄露检测。

---

## 部署与运行

### 支持哪些平台？

| 平台 | 支持 |
|------|------|
| Linux (x86_64) | ✅ 完整支持 |
| Windows (x86_64) | ✅ 完整支持 |
| macOS (x86_64 / ARM) | ✅ 支持 |
| WASM / WebAssembly | ✅ 支持 |
| ARM 嵌入式 | ✅ 支持（NEON） |

### 编译遇到 GPU 相关错误怎么办？

```bash
# 禁用 GPU
cargo build --no-default-features
```

---

## 开发与扩展

### 如何从 Python 使用 PKS-DB？

```python
from pksdb import PksDb

db = PksDb()
db.create_table({"table_name": "users", "fields": [...]})
result = db.execute({"operation": "select", "table": "users"})
```

Python SDK 通过 `ctypes` 直接调用编译好的动态库，不依赖 PyO3。

### 项目有多少条工程铁律？

PKS-DB 遵循 **26 条工程铁律**，完整定义见贡献指南。涵盖编码规范、预防机制、流程规范、修复原则、审查规范、测试规范和工程实践。

---

## CI 与工具链

### 本地如何一键跑通 CI 等价检查？

```bash
just ci              # fmt + clippy + test + 质量脚本
just security        # cargo-audit + cargo-deny + dudect
just release-check   # 发布前完整检查
```

### macOS CI 为什么用 --no-default-features？

macOS 没有原生 Vulkan 支持，GPU feature 无法编译。CI 矩阵在 macOS 上自动添加 `--no-default-features` 关闭 GPU。

---

## 文档导航

完整文档索引见 [docs/README.md](docs/README.md)。
