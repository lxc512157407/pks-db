# Plan 11：对外发布准备
> **目标**：将 PKS-DB 从"内部工程"提升到"可被外部开发者开箱即用的开源项目"。
>
> **定位**：完成 Plan 1-10 的代码治理后，补齐"发布工程"（Packaging & Developer Experience），让陌生开发者能在 5 分钟内跑起来第一个示例。
>
> **Tier**：Tier 1（Plan 1-10 完成后启动）
> **预计周期**：1-2 周
> **前置依赖**：Plan 1（配置/错误）、Plan 4（多实例）、Plan 7（CI/CONTRIBUTING）

---

## 11.1 可并行关系
| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | Plan 5（架构正交化，不碰对外 API）、Plan 9（测试基础设施） |
| **依赖本 Plan 完成后才能开始** | 无 |
| **本 Plan 依赖的前置 Plan** | Plan 1、Plan 4、Plan 7 |

---

## 11.2 当前发布资产盘点（2026-06-19）

| 资产 | 状态 | 评估 |
|------|------|------|
| README.md | ✅ 已有 | 有 Rust+Python quick start、架构图、DSQP 介绍。但版本/edition 信息需更新 |
| Cargo.toml 元数据 | ⚠️ 基本完整 | 有 name/version/description/license/repository/readme/keywords/categories。**但 version=0.6.0 与 CHANGELOG v0.8.1 不一致** |
| CHANGELOG.md | ✅ 已有 | 从 v0.8.1 起，含论文实现记录 |
| CONTRIBUTING.md | ❌ **严重过时** | 写"14 条铁律/文件≤300行/函数≤30行"——现为 22 条铁律/400行/50行 |
| docs/getting-started.md | ✅ 质量高 | 7 步详尽教程，含运算符/AI记忆/Saga |
| examples/ 目录 | ❌ 不存在 | 无独立可运行示例 |
| crates.io 发布 | ❌ 未发布 | `cargo add pks_db` 不可用 |
| docs.rs 自动文档 | ❌ 未生成 | 未发布到 crates.io，docs.rs 无法构建 |
| rust-toolchain.toml | ❓ 待检查 | CONTRIBUTING.md 引用但需确认存在 |
| .github/PR模板 | ⚠️ 待确认 | Plan 7 S7.x 应处理 |

---

## 11.3 步骤清单

### Phase 1：版本一致性修复（P0）

| 步骤 | 任务 | 文件 | 状态 | 说明 |
|------|------|------|------|------|
| S11.1 | 统一版本号到 `0.8.1` | `Cargo.toml` | ⬜ | 当前 Cargo.toml=0.6.0，CHANGELOG=v0.8.1，必须一致 |
| S11.2 | 修正 README.md 的版本/edition 信息 | `README.md` | ⬜ | README 引用旧架构描述（如"moka 缓存"），需对齐当前实际状态 |
| S11.3 | 修正 Cargo.toml 的 `[features]` 暴露 | `Cargo.toml` | ⬜ | 确认 default features 是否合理（当前 `default=["gpu"]` 可能不适合所有用户） |

### Phase 2：文档准确性（P0）

| 步骤 | 任务 | 文件 | 状态 | 说明 |
|------|------|------|------|------|
| S11.4 | 重写 CONTRIBUTING.md 到 22 条铁律口径 | `CONTRIBUTING.md` | ⬜ | 当前严重过时（14条铁律/300行/30行），改为引用 `project_rules.md` 的 22 条铁律 |
| S11.5 | README quick start 实测可跑 | `README.md` | ⬜ | 逐行验证 Rust 示例代码能 copy-paste 编译运行 |
| S11.6 | 文档与代码交叉验证 | `docs/*.md` | ⬜ | 对照 `docs/development-status.md` 声明的功能 vs 代码实际状态，修正不一致 |

### Phase 3：示例代码（P0）

| 步骤 | 任务 | 文件 | 状态 | 说明 |
|------|------|------|------|------|
| S11.7 | 创建 `examples/` 目录 + 3-5 个可运行示例 | `examples/*.rs` | ⬜ | 每个 `cargo run --example <name>` 必须独立可跑 |
| S11.8 | 示例 1：hello_world（建表+CRUD） | `examples/hello_world.rs` | ⬜ | 5 分钟能理解的极简示例 |
| S11.9 | 示例 2：vector_search（HNSW 向量检索） | `examples/vector_search.rs` | ⬜ | 展示 AI 原生能力 |
| S11.10 | 示例 3：hybrid_search（BM25+HNSW 混合检索） | `examples/hybrid_search.rs` | ⬜ | 展示 RRF 融合 |
| S11.11 | 示例 4：multi_instance（多实例隔离） | `examples/multi_instance.rs` | ⬜ | 展示 Plan 4 成果 |

### Phase 4：API 文档（P1）

| 步骤 | 任务 | 文件 | 状态 | 说明 |
|------|------|------|------|------|
| S11.12 | 公开 API 文档注释覆盖率检查 | `src/lib.rs` 导出项 | ⬜ | `cargo doc --no-deps` 零 warning，所有 pub 项有 `///` |
| S11.13 | 添加 `#[doc(hidden)]` 到内部 API | `src/` | ⬜ | 不对外暴露的实现细节标 hidden，保持公开 API 面 clean |
| S11.14 | API 稳定性分级标注 | `src/` | ⬜ | `#[stable]`/`#[unstable]` 或文档标注 stable/beta/alpha |

### Phase 5：crates.io 发布（P1）

| 步骤 | 任务 | 文件 | 状态 | 说明 |
|------|------|------|------|------|
| S11.15 | `cargo publish --dry-run` 验证 | — | ⬜ | 检查打包内容无敏感文件、大小合理 |
| S11.16 | 首次发布到 crates.io | — | ⬜ | `cargo publish`，启用 `cargo add pks_db` |
| S11.17 | 验证 docs.rs 自动生成 | — | ⬜ | 发布后 docs.rs/pks-db 自动构建文档 |

### Phase 6：发布工程收尾（P2）

| 步骤 | 任务 | 文件 | 状态 | 说明 |
|------|------|------|------|------|
| S11.18 | GitHub Release 模板 | `.github/` | ⬜ | 标准化版本发布流程 |
| S11.19 | SemVer 承诺文档 | `docs/stability.md` | ⬜ | 明确哪些 API 稳定、哪些是 beta |
| S11.20 | LICENSE 文件确认 | `LICENSE` | ⬜ | Apache-2.0 全文存在 |

---

## 11.4 验收标准

> **通用铁律**：所有代码必须符合 `.trae/rules/project_rules.md` 的 23 条铁律（含铁律 23 功能保全、铁律 24 全量编译验证）。CI 通过即证明通用铁律达标，不在此重复。以下仅列出 **Plan 11 特有**的发布工程验收项。
>
> **功能保全（铁律 23）与全量编译（铁律 24）的验收条目不在本 Plan 重复，统一引用 [Plan 0 验收标准](plan0.md)。本 Plan 完成后必须跑通 Plan 0 的 0.3.1/0.3.4 节方可视为最终验收通过。**

### 11.6.1 5 分钟可跑测试（核心）

| 验收项 | 验证方法 | 通过标准 |
|---|---|---|
| 陌生开发者 5 分钟跑起 | 全新 `git clone` → 按 README 步骤 | 能看到第一个查询结果 |
| `cargo add pks_db` | 在新项目中 `cargo add pks_db` | 一键安装成功，无需手动 clone |
| examples 可跑 | `cargo run --example hello_world` | exit 0，输出合理 |

### 11.6.2 文档准确性

| 验收项 | 验证方法 | 通过标准 |
|---|---|---|
| 版本号一致 | `Cargo.toml version == CHANGELOG latest == README badge` | 三者一致 |
| CONTRIBUTING 不过时 | 读 CONTRIBUTING.md | 引用 22 条铁律（非 14 条），文件/函数限制与 project_rules.md 一致 |
| README 示例可跑 | copy-paste README 代码到新项目 | 编译通过，运行正确 |

### 11.6.3 API 文档质量

| 验收项 | 命令 | 通过标准 |
|---|---|---|
| 文档零 warning | `cargo doc --no-deps 2>&1 \| grep warning` | 0 条 |
| 公开 API 注释覆盖 | `cargo doc --no-deps` | 所有 `pub` 项有 `///` 文档 |

### 11.6.4 发布就绪

| 验收项 | 命令 | 通过标准 |
|---|---|---|
| dry-run 通过 | `cargo publish --dry-run` | exit 0 |
| clean build 零错误 | `cargo clean && cargo check` | 0 编译错误（当前有 113 个预存错误，须先修）|

---

## 11.5 阻塞说明

- **S11.16（crates.io 发布）阻塞于 clean build**：当前 `cargo clean && cargo check` 有 113 个预存编译错误（crypto/gpu/mcp 模块声明缺失），必须先修复才能发布
- **S11.12-S11.14 阻塞于 Plan 5**：架构正交化后公开 API 面才稳定，否则文档写了又改
