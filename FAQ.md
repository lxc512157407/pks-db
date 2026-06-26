# PKS-DB 常见问题 FAQ

> 没有找到你的问题？请查阅 [DSQP 协议规范](docs/dsqp.md)、[架构设计](docs/architecture.md) 或提交 [Issue](https://gitee.com/lxc.com/pks-db/issues)。

---

## 目录

- [通用问题](#通用问题)
- [密码学](#密码学)
- [开发与扩展](#开发与扩展)
- [部署与运行](#部署与运行)
- [CI 与工具链](#ci-与工具链)

---

## 通用问题

### Q1: PKS-DB 是什么？

PKS-DB 是一款 **AI Agent 原生嵌入式数据库**，用纯 Rust 编写。它直接执行 **DSQP（Declarative System Query Protocol）** 声明式 JSON 指令，不经过 SQL 解析层，零 SQL 注入风险。内置自研 Bitcask 存储引擎、HNSW 向量检索、BM25 全文检索、RRF 混合搜索、Agent 记忆、Saga 事务、Pipeline 工作流、SM4-GCM 国密加密等能力。

**一句话**：让 AI Agent 用 JSON 安全地操作数据，不需要拼 SQL。

### Q2: PKS-DB 和 SQLite / Redis 有什么区别？

| 维度 | SQLite | Redis | PKS-DB |
|------|--------|-------|--------|
| 查询语言 | SQL | RESP | DSQP（结构化 JSON） |
| 注入风险 | 有（SQL 注入） | 有 | 无（协议层验证） |
| 向量检索 | 需插件 | 无 | 内置 HNSW |
| 全文检索 | FTS5 扩展 | 无 | 内置 BM25 + 中文分词 |
| 混合搜索 | 无 | 无 | 内置 BM25 + HNSW + RRF |
| Agent 记忆 | 无 | 无 | 内置 Remember / Recall |
| 事务编排 | 基础事务 | 基础事务 | Saga 补偿 + Pipeline 工作流 |
| 加密 | 无（SEE 付费） | 企业版 AES | 内置 SM4-GCM 国密 |
| 语言 | C | C | Rust（内存安全） |

### Q3: 支持哪些密码学算法？

PKS-DB 内置 **国密全栈**（GB/T 系列）：

| 算法 | 标准号 | 用途 |
|------|--------|------|
| SM2 | GB/T 32918 | 非对称签名 / 公钥加密（身份认证 + 不可否认） |
| SM3 | GB/T 32905 | 密码哈希（数据完整性 + 密钥派生 KDF） |
| SM4 | GB/T 32907 | 对称加密（SM4-GCM，数据机密性） |
| SM9 | GB/T 38635 | 标识密码 IBE（免 PKI 身份加密，行级权限控制） |

四个算法解决四个不同安全问题（机密性 / 完整性 / 身份认证 / 免 PKI 加密），互为补充而非冗余。

### Q4: 存储引擎是什么？

PKS-DB 使用 **自研双引擎架构**：

- **Bitcask 引擎**（OLTP）：mmap + hash index，行式存储，主键点查 < 5μs，批量写入 >100 万 ops/s
- **PAX 引擎**（OLAP）：列式存储，列级压缩（LZ4/Zstd），Aeris Filter 过滤剪枝，适合扫描密集型场景

VLog KV 分离（WiscKey 风格）自动处理大 Value（≥4KB）。Zone Map 统计索引和 Bloom Filter 快速跳过不相关数据。

### Q5: 需要独立部署数据库服务吗？

**不需要。** PKS-DB 是嵌入式数据库，直接嵌入应用程序进程内调用，没有服务端进程、没有连接池、没有网络开销。

- Rust：`memory_db()?` 一行代码即用
- Python：`PksDb()` 一行代码即用
- Go / C# / Node.js：通过 C ABI FFI 调用

### Q6: PKS-DB 是开源的吗？

是的，使用 **Apache-2.0** 许可证。仓库地址：[gitee.com/lxc.com/pks-db](https://gitee.com/lxc.com/pks-db)。

### Q7: PKS-DB 支持 SQL 吗？

**不直接支持 SQL。** PKS-DB 使用 DSQP 作为查询接口。设计理由：SQL 字符串拼接存在注入风险，AI Agent 学习 SQL 成本高（100+ 关键字），DSQP 首次正确率 ~99.5%（SQL 约 80%）。

SQL 到 DSQP 的映射：`SELECT` → `"operation": "select"`，`INSERT` → `"operation": "insert"`，以此类推。

---

## 密码学

### Q8: SM2/SM3/SM4/SM9 符合哪些国标？

| 算法 | 国家标准 | PKS-DB 实现 |
|------|---------|------------|
| SM2 | GB/T 32918-2016 | 签名 / 验签 / 公钥加密 |
| SM3 | GB/T 32905-2016 | 哈希 / HMAC |
| SM4 | GB/T 32907-2016 | SM4-GCM AEAD 加密 |
| SM9 | GB/T 38635-2016 | 签名 / 验签 / 密钥封装 IBE |

所有算法均通过 **KAT（Known Answer Test）** 验证，对照国标测试向量。测试文件位于 `tests/<algo>_kat_tests.rs`。

### Q9: SM9 配对运算是怎么实现的？

SM9 基于双线性配对（Bilinear Pairing），PKS-DB 实现包括：

- **Miller Loop**：配对计算的核心循环
- **Final Exponentiation**：最终幂运算
- **Fp / Fp2 / Fp4 / Fp6 / Fp12 域运算**：分层有限域算术
- **Montgomery CIOS 乘法**：大数乘法优化（CIOS = Coarsely Integrated Operand Scheduling）

实现位于 `src/crypto/sm9/pairing/` 和 `src/crypto/field/` 模块。

**性能**：单次配对运算约 10-30ms（CPU 单核），SM9 不追求性能极致，只做合规可用级（配对密码 2030 淘汰，见 Plan 16）。GPU 批量加速可提升 10-100 倍。

### Q10: 密码学实现有常量时间保证吗？

**是的。** 关键安全路径使用常量时间原语：

| 原语 | 实现 |
|------|------|
| 常量时间比较 | `subtle` crate（`ConstantTimeEq`） |
| 敏感内存清零 | `zeroize` crate（`Zeroize` trait） |
| 模逆运算 | `crypto-bigint` crate 的 safegcd（已知正确实现） |
| 条件交换 | `crypto-bigint` 的 `ConditionalSelect` |

CI 集成 **dudect 时序泄露检测**（`.github/workflows/ci.yml` 的 `dudect-timing` job），通过标准：所有 bench 输出 `|tau| < 0.20`（Reparaz et al. 2017）。

### Q11: 为什么一个数据库需要四个国密算法？

四个算法解决四个完全不同的安全问题：

- **SM4**：机密性（别人看不到数据）
- **SM3**：完整性（数据没被篡改）
- **SM2**：身份认证 + 不可否认（证明是谁做的）
- **SM9**：免 PKI 身份加密（用 ID 当公钥，行级权限控制）

缺任何一个都有对应安全漏洞。详见 [密码学选型指南](docs/crypto-selection-guide.md)。

### Q12: Tongsuo 和自研后端有什么区别？

| 维度 | Tongsuo 后端（`sec-tongsuo`） | 自研后端（默认） |
|------|-------------------------------|-----------------|
| 底层 | Tongsuo C 库（assembly 优化） | 纯 Rust 实现 |
| 认证 | GM/T 一级 + 信创认证 | 无认证（需自行认证） |
| 依赖 | 需系统安装 Tongsuo | 零 C 依赖 |
| 适用场景 | 信创合规（政府/金融） | 海外 / 嵌入式 / WASM |

通过 Cargo feature 一键切换，条件编译保证同一时刻只有一套实现。

---

## 开发与扩展

### Q13: 如何添加一个新的密码学算法？

1. **实现模块**：在 `src/crypto/<algo_name>/` 下创建模块，遵循现有 SM2/SM3/SM4/SM9 的结构
2. **KAT 测试**：在 `tests/<algo_name>_kat_tests.rs` 添加至少 2 组国标测试向量
3. **常量时间**：密码学原语使用 `subtle` / `zeroize` / `crypto-bigint`
4. **注释密度**：每 3-5 行代码 1 条注释，解释算法步骤（铁律 21）
5. **错误处理**：使用 `PksResult<T>`，禁止 `unwrap()` / `panic!()`（铁律 1）
6. **文件限制**：核心逻辑 ≤ 400 行（铁律 2），函数 ≤ 50 行 + 圈复杂度 ≤ 10（铁律 3）

参考实现：`src/crypto/sm2/`（签名）、`src/crypto/sm9/`（IBE）。

### Q14: 如何扩展存储后端？

PKS-DB 使用 **插件化架构**，存储后端通过 `StorageBackend` trait 扩展：

1. **实现 trait**：在 `src/storage/<your_backend>/` 下实现 `StorageBackend` trait
2. **插件注册**：遵循铁律 25 命名规范：`Plugin::name()` 返回 `storage:<vendor>.<name>`
3. **配置集成**：在 `pks.toml` 中添加配置段，支持 `PKS_*` 环境变量覆盖（铁律 20）
4. **序列化分层**：接口层 TOML/JSON，操作层二进制（铁律 1）
5. **测试**：集成测试放 `tests/`，遵循 AAA 模板（铁律 16/17）

参考实现：`src/storage/bitcask/`（自研 Bitcask）、`src/storage/pax_backend/`（PAX 列存）。

### Q15: 如何添加新的 DSQP 操作？

1. **协议定义**：在 `src/protocol/operation.rs` 的 `DsqpOperation` 枚举中添加新操作
2. **请求/响应类型**：在 `src/protocol/request.rs` / `response.rs` 中添加对应字段
3. **执行器分发**：在 `src/executor/dispatch.rs` 中添加分发分支
4. **实现逻辑**：在 `src/executor/<operation>.rs` 中实现具体逻辑
5. **验证**：在 `src/protocol/validate.rs` 中添加参数校验
6. **测试**：集成测试放 `tests/`

### Q16: 如何从 Python 使用 PKS-DB？

```python
from pksdb import PksDb

db = PksDb()                                              # 初始化（内存模式）
db.create_table({"table_name": "users", "fields": [...]}) # 建表
result = db.execute({"operation": "select", "table": "users"})  # 查询
```

Python SDK 通过 `ctypes` 直接调用编译好的动态库，不依赖 PyO3，不需要 pip install。详见 [README](README.md) 和 `sdk/python/pksdb/`。

### Q17: 项目有多少条工程铁律？在哪查看？

PKS-DB 遵循 **26 条工程铁律**，完整定义见 [`.trae/rules/project_rules.md`](.trae/rules/project_rules.md)。涵盖编码规范（文件/函数长度、注释密度、代码重复度）、预防机制、流程规范、修复原则、审查规范、测试规范和工程实践。开发前请阅读 [CONTRIBUTING.md](CONTRIBUTING.md) 了解核心规则。

### Q18: 如何贡献代码？

请阅读 [CONTRIBUTING.md](CONTRIBUTING.md)，核心流程：

1. Fork 仓库，创建 `feat/` / `fix/` / `docs/` 分支
2. 遵循 26 条铁律开发，写代码前查余量
3. 本地预检：`just ci`
4. 创建 PR，填写自检清单
5. CI 全绿 + Code Review 通过后合并

---

## 部署与运行

### Q19: 支持哪些平台？

| 平台 | 支持 | 说明 |
|------|------|------|
| Linux (x86_64) | ✅ 完整支持 | CI 主力平台 |
| Windows (x86_64) | ✅ 完整支持 | CI 矩阵包含 |
| macOS (x86_64 / ARM) | ✅ 支持 | CI 矩阵包含（GPU feature 默认禁用） |
| WASM / WebAssembly | ✅ 支持 | 纯 Rust，零 C 依赖 |
| ARM 嵌入式 | ✅ 支持 | NEON 向量加速（`neon` feature） |

CI 在 Linux / Windows / macOS 三平台运行全量测试矩阵（`.github/workflows/ci.yml`）。

### Q20: 系统依赖有哪些？

**默认配置（自研后端）**：零 C/C++ 依赖，纯 Rust 编译。

**可选依赖**：

| Feature | 依赖 | 说明 |
|---------|------|------|
| `gpu`（默认启用） | Vulkan / ash | GPU 加速，macOS 默认禁用 |
| `http-server` | hyper | HTTP 服务器模式 |
| `remote-embed` | reqwest | 远程 Embedding API 调用 |
| `sec-tongsuo` | Tongsuo C 库 | 信创认证后端 |
| `sec-xinchuang` | - | 信创合规增强（插件 crate） |

精简构建（零外部依赖）：
```bash
cargo build --no-default-features
```

### Q21: GPU 加速是怎么工作的？

GPU 加速通过 **ash**（Vulkan 绑定）实现，GLSL → SPIR-V 编译（naga，纯 Rust）。覆盖场景：

- SM3 批量哈希（10-100× CPU）
- SM2 批量签名（标量乘法加速）
- 向量距离计算（L2 / Cosine）
- Top-K 排序
- 批量插入

GPU 路由由自适应阈值自动决定（`src/storage/gpu/thresholds.rs`），用户无需手动选择 CPU/GPU。

### Q22: 如何配置数据库参数？

通过 `pks.toml` 配置文件，支持 **环境变量覆盖**（`PKS_*` 前缀，优先级最高）：

```bash
PKS_BITCASK_REGION_SIZE_MB=128     # 覆盖 [bitcask].region_size_mb
PKS_HNSW_EF_SEARCH=200             # 覆盖 [hnsw].ef_search
PKS_BM25_K1=1.8                    # 覆盖 [bm25].k1
PKS_SECURITY_TLS_MIN_VERSION=1.2   # 覆盖 [security].tls_min_version
```

优先级顺序：环境变量 (PKS_*) > table 配置 > instance 配置 > global TOML > 默认值。

完整配置示例见 [`examples/pks.toml`](examples/pks.toml)。

### Q23: 如何备份数据？

使用 DSQP 的 `admin` 操作：

```json
// 备份
{"operation": "admin", "action": "backup", "path": "/data/backup/users.bak"}

// 恢复
{"operation": "admin", "action": "restore", "path": "/data/backup/users.bak"}
```

`admin` 操作默认禁用，需要服务端配置 `admin_enabled: true`。内存模式数据不持久化，如需持久化请传入数据库文件路径初始化。

### Q24: 编译遇到 GPU 相关错误怎么办？

GPU feature 默认启用，需要 Vulkan SDK。如果不需要 GPU 加速：

```bash
# 禁用 GPU
cargo build --no-default-features

# macOS 无 Vulkan 原生支持，CI 自动禁用 gpu feature
cargo build --no-default-features
```

### Q25: 如何运行性能基准测试？

```bash
# 全量 benchmark（需 manual-bench feature）
cargo bench --features manual-bench

# 单个 benchmark
cargo bench --features manual-bench --bench pax_benchmark

# 或使用 justfile
just bench
```

Benchmark 门控在 `manual-bench` feature 下，默认 `cargo test` 不编译 benchmark，避免拖慢测试。

---

## CI 与工具链

### Q26: CI 有哪些 workflow？分别做什么？

| Workflow | 文件 | 说明 |
|----------|------|------|
| **CI** | `.github/workflows/ci.yml` | 跨平台矩阵（Linux/Windows/macOS）：fmt + clippy + test + 质量脚本 |
| **Benchmark** | `.github/workflows/benchmark.yml` | 性能基准回归检测（criterion + benchmark-action），历史趋势跟踪 |
| **API Stability** | `.github/workflows/api-stability.yml` | SemVer 兼容性检查（cargo-semver-checks）+ 公开 API 文档覆盖 |
| **Security Audit** | `.github/workflows/security-audit.yml` | cargo-audit 漏洞扫描 + cargo-deny 许可证/禁用 + unsafe 审计 |

### Q27: cargo-semver-checks 在 Windows 本地安装失败怎么办？

**症状**：`cargo install cargo-semver-checks` 在 Windows MSVC 上编译 `quote` 等 proc-macro 时 build script 报错。

**原因**：Windows MSVC 工具链下部分 proc-macro crate 的 build.rs 兼容性问题。

**解决方案**（任选一种）：

```bash
# 方案 1（推荐）：cargo-binstall 下载预编译二进制
cargo install cargo-binstall
cargo binstall cargo-semver-checks

# 方案 2：直接下载 GitHub Release 预编译包
# 访问 https://github.com/obi1kenobi/cargo-semver-checks/releases
# 下载 cargo-semver-checks-x86_64-pc-windows-msvc.zip
# 解压后将 .exe 放到 ~/.cargo/bin/
```

**CI 不受影响**：CI 使用官方 GitHub Action `obi1kenobi/cargo-semver-checks-action@v2`，在 Linux 上自动安装。

### Q28: cargo fmt --check 报格式不一致怎么办？

```bash
# 一键修复全部格式问题
cargo fmt

# 然后验证
cargo fmt --check   # 应返回 exit 0
```

常见格式问题：`use` import 排序、`if` 单行展开、`assert!` 参数换行。这些是 rustfmt 自动处理的，无需手动修改。

### Q29: cargo-semver-checks 报 "crate not found in registry" 怎么办？

**原因**：项目尚未发布到 crates.io，cargo-semver-checks 默认从 registry 查找基线版本。

**解决方案**：使用 `--baseline-rev` 与 git 提交对比：

```bash
# 与上一个 commit 对比
cargo semver-checks --baseline-rev HEAD~1

# 或使用 justfile
just semver

# 与指定 tag 对比
cargo semver-checks --baseline-rev v0.6.0
```

发布到 crates.io 后，去掉 `--baseline-rev` 即可自动与 registry 版本对比。

### Q30: cargo deny check 失败怎么排查？

```bash
# 分维度逐项检查，定位具体问题
cargo deny check advisories   # 安全公告
cargo deny check licenses     # 许可证合规
cargo deny check bans         # 禁用 crate / 重复版本
cargo deny check sources      # crate 来源（禁止 git 依赖）
```

常见问题：
- **许可证不合规**：检查 `deny.toml` 的 `[licenses] allow` 列表，添加缺失的许可证
- **重复版本**：`[bans] multiple-versions = "deny"` 时，运行 `cargo tree -d` 查看重复依赖
- **安全公告**：运行 `cargo audit` 查看具体 RUSTSEC 编号

### Q31: 本地如何一键跑通 CI 等价检查？

```bash
# 安装 just（如未安装）
cargo install just

# 完整 CI 预检
just ci              # fmt + clippy + test + 质量脚本

# 安全扫描套件
just security        # cargo-audit + cargo-deny + dudect

# 发布前完整检查
just release-check   # ci + security + semver + doc-check
```

### Q32: macOS CI 矩阵为什么用 --no-default-features？

macOS 没有原生 Vulkan 支持，GPU feature（依赖 `ash`/Vulkan）无法编译。CI 矩阵在 macOS 上自动添加 `--no-default-features` 关闭 GPU：

```yaml
# ci.yml 矩阵配置
- os: macos-latest
  cargo-flags: "--no-default-features"
  label: "macOS (no GPU)"
```

本地 macOS 开发也需 `cargo build --no-default-features`。所有非 GPU 代码通过 `#[cfg(feature = "gpu")]` 正确门控。

---

## 文档导航

### Q33: 文档在哪里？有哪些文档？

PKS-DB 的文档统一放在 [docs/](docs/) 目录下，入口是 [文档中心](docs/README.md)。文档分为以下分组：

| 分组 | 目录 | 核心文档 |
|------|------|----------|
| **入门** | `docs/` | README.md、install.md、hello-world.md、getting-started.md |
| **社区** | `docs/` | CONTRIBUTING.md、CODE_OF_CONDUCT.md、SECURITY.md |
| **操作详解** | `docs/operations/` | 60+ 种 DSQP 操作说明（select/insert/update/delete/aggregate/vector/text/hybrid/memory/transaction/saga/pipeline/graph/knowledge-graph/observe） |
| **存储引擎** | `docs/storage/` | Bitcask KV、Zone Map、Bloom Filter、二级索引、二进制编解码、SM4 加密 |
| **检索引擎** | `docs/search/` | BM25 全文检索、HNSW 向量检索、RRF 混合检索、中文分词 |
| **高级功能** | `docs/features/` | Agent Memory、CRDT、Saga 事务编排 |
| **开发指南** | `docs/guides/` | Rust API、Python SDK、Schema 定义、迁移指南、性能调优、安全加密 |
| **场景案例** | `docs/examples/` | AI Agent 记忆、语义搜索、电商系统 |
| **参考文档** | `docs/reference/` | 错误代码、操作符参考 |
| **性能基准** | `docs/benchmarks/` | 多维性能测试数据 |
| **历史归档** | `docs/archive/` | 已完成/已过期的历史文档 |

**入坑推荐路径**：文档中心 → 安装指南 → 3 分钟 Hello World → 快速开始 → DSQP 协议 → 操作详解。
