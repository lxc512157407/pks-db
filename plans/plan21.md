# Plan 21：代码质量对标顶级开源项目专项治理

> **目标**：基于 2026-06-25 全量源码质量审计结论（727 文件 / 90,481 行 / 183 测试文件），将 PKS-DB 从"中等偏上开源项目"提升到"顶级开源项目"水平。
>
> **定位**：解决 Plan 11（对外发布）未能覆盖的**结构性代码质量问题** + **社区建设短板**，对标 RustCrypto / TiKV / datafusion / ring。
>
> **Tier**：Tier 1（Plan 11 完成后启动）
> **预计周期**：2-3 周
> **前置依赖**：Plan 1-20（已完成）、Plan 0（功能保全基线已建立）
>
> **驱动来源**：用户 2026-06-25 询问"项目代码质量在开源项目中处于什么位置" → 评估结论"中等偏上，部分领域达到专业级" → 识别出 4 项关键改进点整合为 Plan 21。

---

## 21.0 摘要（TL;DR）

| 问题 | 现状 | 目标 | 优先级 |
|------|------|------|--------|
| 大文件超限 | pairing/mod.rs 586行 / registry.rs 402行 | 拆分至 ≤400/600 行 | P0 |
| 社区建设 | CONTRIBUTING.md 严重过时、缺乏教程 | 完整社区工程体系 | P0 |
| Fuzz 测试 | 密码学代码 0 个 fuzz harness | 核心密码学函数 100% 覆盖 | P0 |
| API 稳定性 | 缺少稳定性分级、breaking change 流程 | SemVer 承诺 + 弃用流程 | P1 |
| 性能基线 | 缺正式 benchmark 报告 + 跨平台数据 | CI 自动化 benchmark 跟踪 | P1 |

**核心结论**：PKS-DB 在国密合规领域已达专业级（GB/T 38635 / GB/T 32918 全套实现），但**工程化对标顶级开源项目**仍存在 4 项明显短板。Plan 21 将系统化解决。

---

## 21.1 依赖关系

| 关系 | Plan |
|------|------|
| **依赖** | Plan 0（功能保全）、Plan 7（CI/CONTRIBUTING）、Plan 11（对外发布基础） |
| **可并行** | Plan 20（SM9 性能优化） |
| **后续** | 无（收尾 Plan） |

---

## 21.2 当前质量现状（2026-06-25 全量审计）

### 21.2.1 编译与静态检查

| 检查项 | 命令 | 状态 |
|--------|------|------|
| 格式化 | `cargo fmt --check` | ✅ 0 警告 |
| Clippy 零容忍 | `cargo clippy --all-targets -- -D warnings` | ✅ 0 错误 |
| 全量编译 | `cargo check --all-targets` | ✅ 0 错误 |
| 单元测试 | `cargo test --lib` | ✅ 0 失败（lib 阶段） |

### 21.2.2 文件规模（Top 10）

| 文件 | 行数 | 铁律 2 限制 | 合规性 |
|------|------|-------------|--------|
| [pairing/mod.rs](file:///d:/UGit/nnd-all/pks-db/src/crypto/sm9/pairing/mod.rs) | 586 | 数据结构 ≤600 | ⚠️ 接近上限 |
| [field/montgomery/cios.rs](file:///d:/UGit/nnd-all/pks-db/src/crypto/field/montgomery/cios.rs) | 474 | 核心逻辑 ≤400 | ❌ 超限 18% |
| [plugin/registry.rs](file:///d:/UGit/nnd-all/pks-db/src/plugin/registry.rs) | 402 | 核心逻辑 ≤400 | ❌ 超限 0.5% |
| [mcp/http.rs](file:///d:/UGit/nnd-all/pks-db/src/mcp/http.rs) | 346 | ≤400 | ✅ |
| [engine/mod.rs](file:///d:/UGit/nnd-all/pks-db/src/engine/mod.rs) | 329 | ≤400 | ✅ |

### 21.2.3 社区建设现状

| 资产 | 状态 | 评估 |
|------|------|------|
| CONTRIBUTING.md | ❌ 严重过时 | 写"14 条铁律/300行/30行"——现为 26 条铁律/400行/50行 |
| examples/ 目录 | ⚠️ 仅有 basic | 缺少 vector_search / hybrid_search / multi_instance / sm9 完整示例 |
| 教程 | ❌ 缺失 | 无 step-by-step tutorial |
| FAQ | ⚠️ 散落在 docs/ | 缺少集中 FAQ.md |
| ISSUE_TEMPLATE | ❌ 缺失 | 无 bug report / feature request 模板 |
| PULL_REQUEST_TEMPLATE | ❌ 缺失 | 无 PR 自检清单 |

### 21.2.4 Fuzz 测试现状

| 模块 | Fuzz Harness | 状态 |
|------|--------------|------|
| SM2 sign/verify | 0 | ❌ 完全缺失 |
| SM3 hash | 0 | ❌ 完全缺失 |
| SM4 encrypt/decrypt | 0 | ❌ 完全缺失 |
| SM9 sign/verify | 0 | ❌ 完全缺失 |
| ART tree insert/lookup | 0 | ❌ 完全缺失 |
| Bitcask engine CRUD | 0 | ❌ 完全缺失 |

**风险评估**：密码学代码在生产环境面临恶意输入攻击，缺乏 fuzz 覆盖等同于在开源项目里裸奔（参考 2024 年 OpenSSL 多个 CVE 由 fuzz 工具发现）。

### 21.2.4 重复代码现状（jscpd 全量扫描，2026-06-25）

| 指标 | 数值 | 评价 |
|------|------|------|
| 文件总数 | 678 个 | - |
| 代码总行数 | 106,598 行 | - |
| 重复克隆数 | 390 处 | - |
| **重复率（行）** | **4.36%** | ✅ 良好（<5% 为优秀） |
| **重复率（token）** | **5.41%** | 🟡 一般 |

**重复代码分类**：
- 生产代码重复：secure_record 双 provider、secondary_index 两实现、quotient_filter 模块拆分不彻底
- 向量搜索多策略重复：HNSW 5 种搜索策略（adaptive/leann/mips/navi/shg）有大量相似代码（性能优先，可接受）
- SIMD 跨平台重复：x86 SIMD vs ARM NEON（架构差异，可接受）
- 测试代码重复：正常可接受

**详细报告**：[`docs/code-quality/code-quality-audit-2026-06-25.md`](file:///d:/UGit/nnd-all/pks-db/docs/code-quality/code-quality-audit-2026-06-25.md)

---

## 21.3 步骤清单

### Phase 1：文件拆分（P0，阻断性）

> **铁律 2 强制**：核心逻辑文件 ≤400 行，纯数据结构/枚举 ≤600 行。超限文件必须拆分。

#### S21.1 拆分 `crypto/sm9/pairing/mod.rs`（586 → ≤500）

| 子模块 | 职责 | 目标行数 |
|--------|------|----------|
| `pairing/mod.rs` | 模块入口 + 公共 API + 配对主函数 | ≤200 |
| `pairing/miller_loop.rs` | Miller loop 实现 + 线函数 | ≤200 |
| `pairing/final_exp.rs` | Final exponentiation + 配套辅助 | ≤200 |
| `pairing/frobenius.rs` | Frobenius 映射 + 线性变换 | ≤150 |
| `pairing/jacobian.rs` | Jacobian 坐标转换（已存在，验证行数） | ≤150 |

**验收**：
- 5 个子文件全部存在
- `mod.rs` 行数 ≤200
- 公开 API 表面不变（`pub use` 重导出）
- `cargo test --test sm9_pairing_correctness_tests` 8/8 PASS
- `cargo test --test sm9_reference_vector_tests` 全过
- `cargo clippy --all-targets -- -D warnings` 0 错误

#### S21.2 拆分 `crypto/field/montgomery/cios.rs`（474 → ≤400）

| 子模块 | 职责 | 目标行数 |
|--------|------|----------|
| `cios/mod.rs` | 模块入口 + 公共 API | ≤100 |
| `cios/core.rs` | 核心 CIOS 乘法（移位/累加逻辑） | ≤250 |
| `cios/cios_block_msvc.rs` | MSVC 块化版本（保持现状） | ≤250 |
| `cios/wide.rs` | 256/512-bit 宽数类型（保持现状） | ≤200 |

**验收**：
- 子文件全部存在
- `mod.rs` 行数 ≤100
- 公开 API 表面不变
- `cargo test --test montgomery_fp12_equivalence_tests` 全过
- `cargo test --test safegcd_tests` 全过
- `cargo clippy --all-targets -- -D warnings` 0 错误

#### S21.3 拆分 `plugin/registry.rs`（402 → ≤300）

| 子模块 | 职责 | 目标行数 |
|--------|------|----------|
| `registry/mod.rs` | 注册表核心（注册/查询/枚举） | ≤200 |
| `registry/lifecycle.rs` | 插件生命周期（init/shutdown/health） | ≤150 |
| `registry/discovery.rs` | 插件发现 + 命名规范校验（铁律 25） | ≤150 |

**验收**：
- 子文件全部存在
- `mod.rs` 行数 ≤200
- `cargo test --test plugin_registry_tests` 全过
- `cargo test --test plugin_integration_tests` 全过
- `cargo clippy --all-targets -- -D warnings` 0 错误
- 铁律 25 命名校验（`grep -E '^[a-z]+:[a-z_]+\.[a-z_]+$'`）全通过

#### S21.4 全量文件长度扫描脚本

> **铁律 2 自动化检查**：编写脚本扫描所有 .rs 文件，超限即报错。

**脚本位置**：`scripts/check-file-length.ps1`

**功能**：
- 扫描 `src/`、`tests/`、`examples/` 下所有 `.rs` 文件
- 核心逻辑文件 >400 行报错
- 数据结构/枚举文件 >600 行报错
- CI 阻断（exit 1）

**验收**：
- 脚本在 `scripts/check-file-length.ps1` 存在
- `pre-commit.ps1` 集成该脚本
- `.github/workflows/ci.yml` 添加 `Run check-file-length` 步骤
- 本地实跑：`pwsh scripts/check-file-length.ps1` exit 0

---

### Phase 2：社区建设（P0）

#### S21.5 重写 CONTRIBUTING.md

> 当前 CONTRIBUTING.md 写"14 条铁律/300行/30行"，必须同步到 26 条铁律/400行/50行口径。

**内容更新**：

```markdown
# Contributing to PKS-DB

> 完整规则：[`.trae/rules/project_rules.md`](file:///d:/UGit/nnd-all/.trae/rules/project_rules.md)

## 26 条铁律速查
- 铁律 2：文件 ≤400/600 行
- 铁律 3：函数 ≤50 行、圈复杂度 ≤10
- 铁律 16：测试代码分离
- 铁律 18：CI 自动化强制
- 铁律 19：Display/Debug 分离
- 铁律 22：代码重复度上限
- 铁律 23：功能保全四道防线
- 铁律 25：插件命名规范
- 铁律 26：IDE 缓冲区写入验证
...

## 开发流程
1. Fork → Branch → Commit
2. 提交前 `pwsh scripts/pre-commit.ps1`
3. PR 模板自检
4. CI 全部通过
5. 至少 1 位 Maintainer approve

## 提交规范
- feat: 新功能
- fix: bug 修复
- refactor: 重构（不改变行为）
- test: 测试
- docs: 文档
- perf: 性能
- chore: 杂项
```

**验收**：
- CONTRIBUTING.md 完全重写
- 引用 26 条铁律（铁律 1-26 全覆盖）
- 文件/函数限制与 `project_rules.md` 一致
- 包含提交规范、PR 流程、CI 链接

#### S21.6 创建 examples/ 目录 + 5 个示例

| 示例 | 文件 | 目标 |
|------|------|------|
| 1. Hello World | `examples/hello_world.rs` | 5 分钟可懂的极简 CRUD |
| 2. Vector Search | `examples/vector_search.rs` | HNSW 检索 + 过滤 |
| 3. Hybrid Search | `examples/hybrid_search.rs` | BM25 + 向量 + RRF |
| 4. Multi-Instance | `examples/multi_instance.rs` | 演示 Plan 4 隔离 |
| 5. SM9 Signature | `examples/sm9_signature.rs` | 国密签名验签完整流程 |

**验收**：
- 5 个示例文件全部存在
- 每个 `cargo run --example <name>` exit 0
- 示例代码不依赖任何未公开 API
- 示例有清晰的 `//!` 模块级文档说明用途

#### S21.7 创建 tutorial/ 教程

| 教程 | 文件 | 内容 |
|------|------|------|
| 入门 | `docs/tutorial/01-quickstart.md` | 安装 + 第一个查询 |
| 中级 | `docs/tutorial/02-dsqp.md` | DSQP 协议详解 + 复杂查询 |
| 高级 | `docs/tutorial/03-plugin.md` | 自定义插件开发 |
| 国密 | `docs/tutorial/04-sm-crypto.md` | SM2/SM3/SM4/SM9 完整使用 |
| 性能 | `docs/tutorial/05-perf-tuning.md` | 配置调优 + benchmark |

**验收**：
- 5 篇教程全部存在
- 每篇教程都附可运行的完整代码片段
- 通过 Markdown 链接交叉引用
- 教程代码 100% 来自已通过 `cargo test` 的示例

#### S21.8 创建 FAQ.md

**内容来源**：汇总 `docs/q1.md`、`docs/q2.md`、`docs/q3.md`、`docs/faq.md` 等已有分散内容。

**结构**：

```markdown
# Frequently Asked Questions

## 安装与编译
- Q: Windows 上编译失败？
- Q: GPU feature 默认启用吗？

## 使用问题
- Q: 如何选择 Bitcask 还是 PAX？
- Q: DSQP 协议与 SQL 的区别？

## 性能调优
- Q: 写入吞吐上不去？
- Q: 向量检索召回率低？

## 密码学
- Q: SM9 与 SM2 性能对比？
- Q: 如何验证 KAT 向量？

## 故障排查
- Q: 数据库锁死？
- Q: cargo test 失败？
```

**验收**：
- `docs/FAQ.md` 存在
- 至少 20 个 FAQ 条目
- 每条 FAQ 含问题描述 + 解决方案 + 相关链接

#### S21.9 创建 ISSUE_TEMPLATE / PULL_REQUEST_TEMPLATE

| 文件 | 模板 |
|------|------|
| `.github/ISSUE_TEMPLATE/bug_report.md` | Bug 报告模板（环境/复现/日志） |
| `.github/ISSUE_TEMPLATE/feature_request.md` | 功能请求模板（动机/方案/替代） |
| `.github/PULL_REQUEST_TEMPLATE.md` | PR 自检清单 |

**PR 模板自检项**：

```markdown
## PR 自检清单（必填）
- [ ] `pwsh scripts/pre-commit.ps1` 全通过
- [ ] `cargo fmt --check` 0 警告
- [ ] `cargo clippy --all-targets -- -D warnings` 0 错误
- [ ] `cargo test --all-targets` 全过
- [ ] 新增/修改的代码有单元测试
- [ ] 公共 API 有 `///` 文档注释
- [ ] 注释密度满足铁律 21
- [ ] CHANGELOG.md 已更新
- [ ] 无 `.back` / `.bak` 临时文件
- [ ] 无遗留 `// TODO` 注释

## 变更说明
<!-- 描述本次 PR 的目的、变更范围、影响面 -->

## 关联 Issue
<!-- Closes #xxx / Fixes #xxx -->
```

**验收**：
- 3 个模板文件存在
- 模板中明确引用铁律 16/17/18/21/22
- 模板含"必填项"和"非必填项"区分

---

### Phase 3：Fuzz 测试（P0，安全关键）

> **背景**：密码学代码面对恶意输入（边信道、错误密文、畸形密钥），缺乏 fuzz 等同于在开源项目裸奔。参考 2024 年多个 OpenSSL CVE 由 OSS-Fuzz 发现。

#### S21.10 集成 cargo-fuzz 工具链

**步骤**：
1. 安装 `cargo-fuzz`：`cargo install cargo-fuzz`
2. 添加 fuzz 目录：`cargo fuzz init`
3. CI 集成 OSS-Fuzz 风格：`cargo +nightly fuzz run <target> -- -max_total_time=300`

**验收**：
- `fuzz/` 目录存在
- `fuzz/Cargo.toml` 配置完成
- `cargo fuzz list` 列出所有 fuzz target

#### S21.11 SM2 sign/verify fuzz

**Fuzz Target**：
- `fuzz/fuzz_targets/fuzz_sm2_sign.rs`
- `fuzz/fuzz_targets/fuzz_sm2_verify.rs`
- `fuzz/fuzz_targets/fuzz_sm2_sign_verify_roundtrip.rs`

**覆盖场景**：
- 随机 message 输入
- 畸形私钥（0、n-1、超过 n）
- 畸形签名 r/s（0、n-1、超过 n）
- 空消息、超长消息
- 错误曲线参数

**验收**：
- 3 个 fuzz target 存在
- 每个 target 跑 5 分钟无 panic
- `cargo fuzz run fuzz_sm2_sign_verify_roundtrip -- -max_total_time=300` 0 crash
- 发现 0 个新 bug（已通过 KAT 测试确认）

#### S21.12 SM3 hash fuzz

**Fuzz Target**：
- `fuzz/fuzz_targets/fuzz_sm3_hash.rs`
- `fuzz/fuzz_targets/fuzz_sm3_hmac.rs`

**覆盖场景**：
- 随机输入（长度 0-10000 字节）
- 边界长度（0、1、55、56、64、127、128、1024、65536）
- HMAC 畸形 key（空、超长）
- 与 GmSSL/OpenSSL hash 结果对比

**验收**：
- 2 个 fuzz target 存在
- 5 分钟无 panic
- `cargo fuzz run fuzz_sm3_hash -- -max_total_time=300` 0 crash

#### S21.13 SM4 encrypt/decrypt fuzz

**Fuzz Target**：
- `fuzz/fuzz_targets/fuzz_sm4_ecb.rs`
- `fuzz/fuzz_targets/fuzz_sm4_cbc.rs`
- `fuzz/fuzz_targets/fuzz_sm4_gcm.rs`

**覆盖场景**：
- 畸形 key（0、全 1、超长）
- 畸形 IV/nonce
- AAD 长度边界
- 密文篡改检测

**验收**：
- 3 个 fuzz target 存在
- 5 分钟无 panic
- GCM 认证标签篡改检测率 100%

#### S21.14 SM9 sign/verify fuzz

**Fuzz Target**：
- `fuzz/fuzz_targets/fuzz_sm9_sign.rs`
- `fuzz/fuzz_targets/fuzz_sm9_verify.rs`
- `fuzz/fuzz_targets/fuzz_sm9_kem_encaps_decaps.rs`

**覆盖场景**：
- 随机 ID
- 畸形 master key / user key
- 签名 (h, S) 篡改
- 加密 ciphertext 篡改

**验收**：
- 3 个 fuzz target 存在
- 5 分钟无 panic
- 与参考向量一致性 100%

#### S21.15 ART tree / Bitcask fuzz

**Fuzz Target**：
- `fuzz/fuzz_targets/fuzz_art_insert.rs`
- `fuzz/fuzz_targets/fuzz_bitcask_crud.rs`

**覆盖场景**：
- 随机 key（i64 边界：i64::MIN、i64::MAX、0）
- 重复 key 覆盖
- 大小 value（0、空、1MB）
- 顺序插入 vs 乱序插入

**验收**：
- 2 个 fuzz target 存在
- 5 分钟无 panic
- `cargo test --test alt_index_art_tests` 全过

#### S21.16 Fuzz 测试 CI 集成

**CI 步骤**（`.github/workflows/fuzz.yml`）：

```yaml
name: Fuzz Tests
on:
  schedule:
    - cron: '0 2 * * *'  # 每天凌晨 2 点
  workflow_dispatch:  # 手动触发

jobs:
  fuzz:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@nightly
      - run: cargo install cargo-fuzz
      - run: cargo +nightly fuzz run fuzz_sm2_sign_verify_roundtrip -- -max_total_time=300
      - run: cargo +nightly fuzz run fuzz_sm3_hash -- -max_total_time=300
      - run: cargo +nightly fuzz run fuzz_sm4_gcm -- -max_total_time=300
      - run: cargo +nightly fuzz run fuzz_sm9_verify -- -max_total_time=300
```

**验收**：
- `.github/workflows/fuzz.yml` 存在
- 定时任务每天运行
- 任何 crash 自动创建 GitHub Issue
- 手动触发 workflow 成功

---

### Phase 4：API 稳定性与 SemVer（P1）

#### S21.17 公开 API 稳定性分级

> **背景**：当前 `PksDb`、`DsqpRequest`、`DsqpResponse` 等核心 API 没有稳定性标注，外部用户不知道哪些可以放心依赖。

**分级方案**：

| 等级 | 标注 | 含义 | 适用范围 |
|------|------|------|----------|
| **stable** | `#[stable]` | SemVer 保护，breaking change 走 major version | `PksDb::open_memory`、`execute` |
| **beta** | `#[deprecated(since)]` 提示或 `#[unstable]` | API 可能在 minor version 改动 | `observe`、`subscribe` |
| **alpha** | `#[doc(hidden)]` + 注释 | 实验性，可能随时删除 | 内部实现细节 |

**实现**：
```rust
/// 打开内存数据库
///
/// # Stability
/// **stable** since 0.8.0
#[stable(feature = "memory_db", since = "0.8.0")]
pub fn open_memory() -> PksResult<Self> { ... }

/// AI Agent 事件监听
///
/// # Stability
/// **beta** - API 可能在 0.9.x 调整
#[doc(cfg(feature = "agent"))]
pub fn observe(&self, ...) -> ... { ... }
```

**验收**：
- `src/lib.rs` 公开 API 全部有稳定性标注
- `docs/stability.md` 列出所有 stable/beta/alpha API
- CI 检查：`cargo public-api` 报告 API 变更（breaking change 检测）

#### S21.18 弃用流程

> **背景**：API 演进不可避免，需要明确的 deprecation 流程。

**流程**：
1. 标记 `#[deprecated(since = "0.9.0", note = "use new_method instead")]`
2. 至少保留 2 个 minor version（6 个月）
3. CHANGELOG 标注 `Deprecated`
4. release notes 明确说明迁移路径

**验收**：
- 文档 `docs/deprecation-policy.md` 存在
- 至少 1 个 deprecation 实例（如果存在废弃 API）

#### S21.19 SemVer 承诺文档

**文件**：`docs/stability.md`

**内容**：
```markdown
# API Stability Policy

## SemVer 承诺
我们遵循 [Semantic Versioning](https://semver.org/)：
- MAJOR: breaking changes（每 12 个月一次）
- MINOR: 新功能（每 1-2 个月）
- PATCH: bug fix（按需）

## stable API 列表
参见 `cargo public-api` 输出
- `pks_db::PksDb::open_memory`
- `pks_db::PksDb::open_path`
- `pks_db::PksDb::execute`
- `pks_db::DsqpRequest`
- `pks_db::DsqpResponse`
- `pks_db::PksError`
- `pks_db::PksResult`

## beta API 列表
- `pks_db::PksDb::observe`
- `pks_db::PksDb::actuate`
- `pks_db::PksDb::subscribe`
- `pks_db::PksDb::call`

## 弃用时间表
- v0.9.0: 弃用 XXX
- v1.0.0: 移除 XXX（v0.9.0 标记 6 个月后）
```

**验收**：
- `docs/stability.md` 存在
- 至少列出 10 个 stable API
- beta API 标注明确
- 包含 12 个月发布周期说明

---

### Phase 5：性能基线与跨平台测试（P1）

#### S21.20 CI 集成 criterion benchmark

**目标**：每次 PR 自动跑 benchmark，检测性能回归。

**CI 步骤**（`.github/workflows/bench.yml`）：

```yaml
name: Benchmark
on:
  pull_request:
    paths:
      - 'src/**'
      - 'Cargo.toml'

jobs:
  bench:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo bench --bench dsqp_benchmark -- --warm-up-time 2 --measurement-time 10
      - uses: actions/upload-artifact@v4
        with:
          name: bench-results
          path: target/criterion/
```

**验收**：
- `.github/workflows/bench.yml` 存在
- 跑全量 criterion benchmark
- 结果作为 artifact 上传
- 性能回归 >10% 自动评论 PR

#### S21.21 跨平台 CI 矩阵

> **背景**：当前 CI 只在 ubuntu-latest 跑测试，Windows/macOS 兼容性靠人工验证。

**平台矩阵**：

| 平台 | Rust 版本 | 测试范围 |
|------|-----------|----------|
| ubuntu-latest | stable + beta | 全量 |
| windows-latest | stable | 全量 |
| macos-latest | stable | 全量 |

**验收**：
- `.github/workflows/ci.yml` 矩阵配置
- 三个平台 `cargo test --all-targets` 全过
- GPU 测试在 Windows/macOS 上 `#[cfg(target_os = "linux")]` 隔离

#### S21.22 性能基线报告

**文件**：`docs/benchmarks/baseline-v0.8.2.md`

**内容**：

| Benchmark | 数值 | 平台 | Rust | 优化 |
|-----------|------|------|------|------|
| 点查延迟 | X μs | i9-14900HX | 1.83 | -O3 LTO |
| 批量写入 | Y M ops/s | i9-14900HX | 1.83 | -O3 LTO |
| SM2 签名 | Z ms | i9-14900HX | 1.83 | -O3 LTO |
| SM9 验签 | W ms | i9-14900HX | 1.83 | -O3 LTO |
| HNSW 检索（recall=0.95） | V QPS | i9-14900HX | 1.83 | -O3 LTO |

**验收**：
- 报告含 5+ 关键 benchmark 数值
- 对标 GmSSL / TiKV / datafusion 横向对比
- 包含复现命令

---

### Phase 6：重复代码治理（P1，铁律 22）

> **铁律 22**：代码重复度上限。生产代码重复率 ≤3%，测试代码重复率 ≤10%。

**背景**：2026-06-25 jscpd 全量扫描显示整体重复率 4.36%（行）/ 5.41%（token），生产代码部分模块超过 3% 红线。

#### S21.23 secure_record 双 provider 公共 trait 提取（P0）

**问题**：[`gmcrypto_provider.rs`](file:///d:/UGit/nnd-all/pks-db/src/storage/secure_record/gmcrypto_provider.rs) 与 [`internal_provider.rs`](file:///d:/UGit/nnd-all/pks-db/src/storage/secure_record/internal_provider.rs) 有 36 行重复（加密/解密/封装逻辑高度相似）。

**方案**：
1. 提取 `SecureRecordProvider` trait，定义 `encrypt`/`decrypt`/`wrap_key`/`unwrap_key` 接口
2. 两个 provider 分别实现 trait
3. 公共辅助函数（padding、IV 生成等）移到 `common.rs`

**验收**：
- `src/storage/secure_record/common.rs` 存在
- 两个 provider 均实现 `SecureRecordProvider` trait
- 重复行数从 36 降至 ≤10 行
- `cargo test --test secure_record_tests` 全过
- `cargo clippy --all-targets -- -D warnings` 0 错误

#### S21.24 quotient_filter 模块重复清理（P1）

**问题**：[`quotient_filter.rs`](file:///d:/UGit/nnd-all/pks-db/src/storage/quotient_filter.rs) 与 [`quotient_filter_helpers.rs`](file:///d:/UGit/nnd-all/pks-db/src/storage/quotient_filter/quotient_filter_helpers.rs) 有 14 行重复，属于模块拆分不彻底。

**方案**：
1. 确认 helpers 中的函数是否被外部使用
2. 若仅内部使用，合并回主文件或统一重导出
3. 消除两份完全相同的实现

**验收**：
- 重复克隆从 3 处降至 0
- `cargo test --test quotient_filter_tests` 全过
- 对外 API 不变

#### S21.25 secondary_index 公共逻辑提取（P1）

**问题**：[`equality.rs`](file:///d:/UGit/nnd-all/pks-db/src/storage/secondary_index/equality.rs#L44-L58) 与 [`range.rs`](file:///d:/UGit/nnd-all/pks-db/src/storage/secondary_index/range.rs#L134-L148) 有 15 行重复（索引构建/遍历逻辑）。

**方案**：
1. 提取 `SecondaryIndexBase` trait 或 struct
2. equality 和 range 各自继承/组合
3. 公共错误处理、元数据管理移到底层

**验收**：
- 重复行数从 15 降至 ≤5 行
- `cargo test --test secondary_index_tests` 全过
- 性能无回退（benchmark 对比）

#### S21.26 重复代码检测 CI 集成（P0，铁律 22 自动化）

**目标**：每次 PR 自动检测重复代码，超过阈值阻断合并。

**方案**：
1. CI 中添加 jscpd 步骤
2. 配置阈值：生产代码 ≤3%，测试代码 ≤10%
3. 超过阈值输出报告并阻断 PR
4. 生成 HTML 报告作为 artifact 上传

**CI 配置**（`.github/workflows/code-quality.yml`）：

```yaml
name: Code Quality
on: [pull_request]

jobs:
  duplication:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-node@v4
        with:
          node-version: '20'
      - run: npx jscpd --pattern "src/**/*.rs" --min-lines 6 --reporters json --output target/jscpd .
      - name: Check duplication threshold
        run: |
          RATE=$(jq '.statistics.total.percentage' target/jscpd/jscpd-report.json)
          echo "Duplication rate: $RATE%"
          if (( $(echo "$RATE > 3.0" | bc -l) )); then
            echo "Duplication rate exceeds 3% threshold"
            exit 1
          fi
```

**验收**：
- CI 配置文件存在
- 重复率超过阈值时 CI 失败
- 报告生成并上传
- 本地可复现：`npx jscpd --pattern "src/**/*.rs" .`

---

## 21.4 验收标准

> **通用铁律**：所有代码必须符合 `.trae/rules/project_rules.md` 的 26 条铁律（含铁律 23 功能保全、铁律 24 全量编译验证）。CI 通过即证明通用铁律达标，不在此重复。
>
> **功能保全（铁律 23）与全量编译（铁律 24）的验收条目不在本 Plan 重复，统一引用 [Plan 0 验收标准](file:///d:/UGit/nnd-all/pks-db/plans/plan0.md)。本 Plan 完成后必须跑通 Plan 0 的 0.3.1/0.3.4 节方可视为最终验收通过。

### 21.4.1 文件规模（P0）

| 验收项 | 验证方法 | 通过标准 |
|--------|----------|----------|
| pairing/mod.rs ≤200 行 | `Get-Content src/crypto/sm9/pairing/mod.rs \| Measure-Object` | ≤200 |
| cios.rs ≤100 行 | `Get-Content src/crypto/field/montgomery/cios/mod.rs \| Measure-Object` | ≤100 |
| registry.rs ≤200 行 | `Get-Content src/plugin/registry/mod.rs \| Measure-Object` | ≤200 |
| 文件长度扫描脚本 | `pwsh scripts/check-file-length.ps1` | exit 0 |
| CI 集成 | `.github/workflows/ci.yml` 含文件长度检查步骤 | 存在 |

### 21.4.2 社区建设（P0）

| 验收项 | 验证方法 | 通过标准 |
|--------|----------|----------|
| CONTRIBUTING.md 26 条铁律 | `Select-String "铁律 2[0-6]" CONTRIBUTING.md` | 全部覆盖 |
| examples 5 个可运行 | `cargo run --example <name>` | 5/5 exit 0 |
| tutorial 5 篇 | `Get-ChildItem docs/tutorial/*.md \| Measure-Object` | Count ≥5 |
| FAQ ≥20 条 | `Select-String "^## Q" docs/FAQ.md` | ≥20 |
| ISSUE_TEMPLATE 存在 | `Get-ChildItem .github/ISSUE_TEMPLATE/*.md` | ≥2 |
| PULL_REQUEST_TEMPLATE 存在 | `Get-ChildItem .github/PULL_REQUEST_TEMPLATE.md` | 1 个 |

### 21.4.3 Fuzz 测试（P0）

| 验收项 | 验证方法 | 通过标准 |
|--------|----------|----------|
| cargo-fuzz 集成 | `cargo fuzz list` | 至少 10 个 target |
| SM2 sign/verify fuzz | `cargo fuzz run fuzz_sm2_sign_verify_roundtrip -- -max_total_time=300` | 0 crash |
| SM3 hash fuzz | `cargo fuzz run fuzz_sm3_hash -- -max_total_time=300` | 0 crash |
| SM4 GCM fuzz | `cargo fuzz run fuzz_sm4_gcm -- -max_total_time=300` | 0 crash |
| SM9 verify fuzz | `cargo fuzz run fuzz_sm9_verify -- -max_total_time=300` | 0 crash |
| ART tree fuzz | `cargo fuzz run fuzz_art_insert -- -max_total_time=300` | 0 crash |
| CI 集成 | `.github/workflows/fuzz.yml` | 存在 + 每天 2 点运行 |

### 21.4.4 API 稳定性（P1）

| 验收项 | 验证方法 | 通过标准 |
|--------|----------|----------|
| 公开 API 全部标注 | `cargo public-api --no-default-features` | 所有 pub 项有 `Stability:` 注释 |
| stability.md 文档 | 读 `docs/stability.md` | 至少 10 个 stable API 列出 |
| deprecation 流程 | 读 `docs/deprecation-policy.md` | 含 2 minor version 保留期 |

### 21.4.5 性能与跨平台（P1）

| 验收项 | 验证方法 | 通过标准 |
|--------|----------|----------|
| CI benchmark | `.github/workflows/bench.yml` | 存在 + 每次 PR 跑 |
| 跨平台 CI 矩阵 | `.github/workflows/ci.yml` | ubuntu + windows + macOS |
| 性能基线报告 | 读 `docs/benchmarks/baseline-v0.8.2.md` | 5+ benchmark 数值 |

### 21.4.6 顶级开源项目对标

| 维度 | 对标 | 目标 |
|------|------|------|
| Clippy 零容忍 | RustCrypto | ✅ 0 错误 |
| CI 多平台 | TiKV | ✅ ubuntu+windows+macOS |
| Fuzz 测试 | OpenSSL | ✅ 密码学全 fuzz |
| SemVer 承诺 | datafusion | ✅ stability.md 文档 |
| examples 完整 | ring | ✅ 5+ 可运行示例 |
| CONTRIBUTING 准确 | sled | ✅ 26 条铁律同步 |

---

## 21.5 阻塞说明

- **S21.1-S21.3 文件拆分**：必须先做，否则铁律 2 长期违规
- **S21.10-S21.16 Fuzz 测试**：依赖 nightly toolchain（CI 装），不阻塞主分支
- **S21.17-S21.19 API 稳定性**：不阻塞 PR 合并，但发布前必须完成
- **S21.20-S21.22 性能基线**：依赖硬件资源（CI 跑 benchmark 5+ 分钟）

---

## 21.6 风险评估

| 风险 | 影响 | 缓解措施 |
|------|------|----------|
| pairing/mod.rs 拆分导致 SM9 性能回退 | P0 性能 | 保留所有内联函数 + 跑 sm9_reference_vector_tests 验证数值一致性 |
| Fuzz 发现真实 bug | P0 安全 | 立即修复 + 加 KAT + 加针对性单元测试 |
| 跨平台 CI 暴露 Windows-only bug | P1 阻塞 | 逐个修复，必要时 `#[cfg(target_os = "linux")]` 隔离 |
| SemVer 标注引发社区争议 | P2 社区 | 提前在 GitHub Discussions 公告 |

---

## 21.7 进度跟踪

| Phase | 步骤 | 状态 | 备注 |
|-------|------|------|------|
| Phase 1 文件拆分 | S21.1-S21.4 | ⬜ 待启动 | P0 阻断 |
| Phase 2 社区建设 | S21.5-S21.9 | ⬜ 待启动 | P0 阻断 |
| Phase 3 Fuzz 测试 | S21.10-S21.16 | ⬜ 待启动 | P0 安全 |
| Phase 4 API 稳定性 | S21.17-S21.19 | ⬜ 待启动 | P1 |
| Phase 5 性能基线 | S21.20-S21.22 | ⬜ 待启动 | P1 |

---

## 21.8 关联文档

- [Plan 0：功能保全基线](file:///d:/UGit/nnd-all/pks-db/plans/plan0.md) - 铁律 23/24 通用基线
- [Plan 7：代码质量治理](file:///d:/UGit/nnd-all/pks-db/plans/plan7.md) - S7.10-S7.18 P1/P2 任务
- [Plan 11：对外发布准备](file:///d:/UGit/nnd-all/pks-db/plans/plan11.md) - 发布工程基础
- [Plan 18：插件化架构演进](file:///d:/UGit/nnd-all/pks-db/plans/plan18.md) - 插件命名规范
- [.trae/rules/project_rules.md](file:///d:/UGit/nnd-all/.trae/rules/project_rules.md) - 26 条铁律
- [CONTRIBUTING.md](file:///d:/UGit/nnd-all/pks-db/CONTRIBUTING.md) - 当前严重过时
- [README.md](file:///d:/UGit/nnd-all/pks-db/README.md) - 项目入口

---

## 21.9 验收签字

> **审核者签字区**（最终验收时填写）

- [ ] Phase 1（文件拆分）全部完成
- [ ] Phase 2（社区建设）全部完成
- [ ] Phase 3（Fuzz 测试）全部完成
- [ ] Phase 4（API 稳定性）全部完成
- [ ] Phase 5（性能基线）全部完成
- [ ] `cargo test --all-targets` 全过
- [ ] `cargo clippy --all-targets -- -D warnings` 0 错误
- [ ] `cargo fmt --check` 0 警告
- [ ] 文件长度扫描脚本 0 违规
- [ ] Fuzz 测试 0 crash
- [ ] 跨平台 CI 矩阵全过
- [ ] 文档与代码交叉验证通过

**签字日期**：____
**签字审核者**：____
**评分（满分 100）**：____
