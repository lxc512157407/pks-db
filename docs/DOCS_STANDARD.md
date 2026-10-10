# 文档治理标准

本文档定义 PKS-DB 项目的文档编写、组织、维护和归档规范。所有贡献者在编写或修改文档时必须遵守本标准。

---

## 1. 文档体系总览

```
docs/
├── README.md              ← 门户入口，所有文档的导航起点
├── DOCS_STANDARD.md       ← 本文档，文档治理标准（自引用）
├── hello-world.md         ← 3 分钟快速体验
├── getting-started.md     ← 完整入门教程
├── architecture.md        ← 架构设计
├── dsqp.md                ← DSQP 协议规范
├── roadmap.md             ← 版本路线图（维护中）
├── faq.md                 ← 常见问题
├── glossary.md            ← 术语表
├── audiences.md           ← 目标用户画像
│
├── operations/            ← 操作详解（一种操作一篇文档）
├── storage/               ← 存储引擎文档
├── search/                ← 检索引擎文档
├── features/              ← 高级功能文档
├── guides/                ← 开发/使用指南
├── examples/              ← 场景案例
├── reference/             ← API/协议参考
├── standards/             ← 外部标准引用
├── benchmarks/            ← 性能基准报告
├── deep-dive/             ← 深度技术分析
├── comparison/            ← 竞品对比
├── plans/                 ← 规划文档（含 plan 台账）
├── feature-inventory/     ← 功能清单（crate→模块→文件定位地图）
├── test-scenarios/        ← 测试场景
├── research/              ← 研究文档
├── code-quality/          ← 代码质量报告
└── archive/               ← 历史归档
```

> 注：安装指南在仓库根 `INSTALL.md`，版本历史在仓库根 `CHANGELOG.md`（2026-10-09 对齐时点）。

---

## 2. 文档分类

### 2.1 核心文档（docs/ 根目录）

必须长期维护，每个版本都需要审视更新。

| 文档 | 维护频率 | 责任人 |
|------|----------|--------|
| README.md | 每次大版本 | 项目负责人 |
| INSTALL.md（仓库根） | 平台/依赖变更时 | 构建负责人 |
| CONTRIBUTING.md | CI/规范变更时 | 技术负责人 |
| CODE_OF_CONDUCT.md | 很少 | 社区负责人 |
| SECURITY.md | 加密实现变更时 | 安全负责人 |
| DOCS_STANDARD.md | 文档体系变更时 | 文档负责人 |
| faq.md | 每个 Release 审视 | 所有贡献者 |
| CHANGELOG.md（仓库根） | 每个 Release | 发布负责人 |
| roadmap.md | 每季度 | 项目负责人 |

### 2.2 专题文档（子目录）

按领域分目录，一个主题一篇文档：

| 目录 | 内容 | 文档粒度 |
|------|------|----------|
| `operations/` | DSQP 操作详解 | 一个操作 = 一篇 |
| `storage/` | 存储引擎实现 | 一个模块 = 一篇 |
| `search/` | 检索引擎 | 一种检索 = 一篇 |
| `features/` | 高级功能 | 一个 feature = 一篇 |
| `guides/` | 使用/开发指南 | 一个场景 = 一篇 |
| `examples/` | 端到端案例 | 一个案例 = 一篇 |
| `reference/` | 协议/API 参考 | 一个协议对象 = 一篇 |

### 2.3 过程文档

记录开发过程和决策，有明确的生命周期：

| 目录 | 内容 | 生命周期 |
|------|------|----------|
| `plans/` | 计划/方案 | 执行完成后归档 |
| `code-quality/` | 代码质量报告 | 下一轮审计后归档 |
| `deep-dive/` | 深度分析 | 持续更新，过期归档 |
| `comparison/` | 竞品对比 | 版本变化时更新 |

### 2.4 归档文档（archive/）

不再更新但保留历史价值的文档。归档标准见第 5 节。

---

## 3. 命名规范

### 3.1 核心文档

- 使用英文小写，kebab-case 风格
- **不允许**中文文件名、空格、大写字母

```
✅ README.md              ❌ readme.md / 文档中心.md
✅ hello-world.md         ❌ HelloWorld.md / hello world.md
✅ getting-started.md     ❌ getting_started.md
✅ CODE_OF_CONDUCT.md     ❌ code-of-conduct.md（核心文档用大写）
✅ CONTRIBUTING.md
✅ SECURITY.md
✅ DOCS_STANDARD.md
✅ FAQ.md
✅ CHANGELOG.md
```

### 3.2 专题文档

- 英文小写，单个单词或 kebab-case
- 描述文档主题，不使用序号

```
✅ select.md              ❌ 01-select.md / 查询.md
✅ bitcask.md             ❌ Bitcask.md
✅ vector-search.md       ❌ vector_search.md
✅ ai-agent.md            ❌ AI_Agent.md
```

### 3.3 归档文档

格式：`{主题}-{归档日期YYYYMMDD}.md`

```
✅ landing-plan-202606.md
✅ architecture-optimization-202606.md
✅ refactor-backlog-202606.md
```

---

## 4. 文档格式规范

### 4.1 Markdown 规范

所有文档使用 GitHub-Flavored Markdown。必须遵守：

1. **标题层级**：从 `#` 开始，嵌套最多 3 层（`#`、`##`、`###`）
2. **代码块**：必须指定语言标识符，禁止无语言裸块
3. **链接**：使用相对路径引用项目内文档
4. **表格**：必须有表头和分隔行
5. **空行**：标题前必须有空行，代码块前后各一个空行

```markdown
## 标题示例

正文段落。

```rust
fn main() {
    println!("hello");
}
```

### 子标题

| 列A | 列B |
|-----|-----|
| 值1 | 值2 |
```

### 4.2 文档元信息

每个文档开头应包含元信息块（可选，但推荐）：

```markdown
# 文档标题

> **版本**：v1.0
> **更新**：2026-06-26
> **适用版本**：pks-db >= 0.8.0
```

### 4.3 中文写作规范

- 中文与英文之间加空格：`使用 Rust 编写` 而非 `使用Rust编写`
- 中文与数字之间加空格：`支持 60 种操作` 而非 `支持60种操作`
- 专有名词保持原样：`DSQP`、`Bitcask`、`HNSW`、`RRF`
- 使用中文标点：`。` `，` `、`（代码块内除外）

### 4.4 禁止事项

- **禁止**在文档中使用 emoji（README.md 除外）
- **禁止**在文档中放置 base64 图片
- **禁止**复制粘贴大段编译输出到文档
- **禁止**在根目录创建临时 .txt/.md 文件（调试数据放 `docs/archive/`）

---

## 5. 文档生命周期

```
创建 → 维护 → 审视 → [继续维护 | 归档 | 删除]
```

### 5.1 创建

新建文档必须满足：

1. 归类到正确的目录（见第 2 节）
2. 遵循命名规范（见第 3 节）
3. 在 docs/README.md（GitHub 门户） 文档中心添加链接
4. 如果属于当前活跃领域，同步更新 `mkdocs.yml` 导航

### 5.2 审视

每个 Release 周期执行一次文档审视：

1. 检查核心文档是否需要更新
2. 检查过程文档是否可归档
3. 检查 archive/ 是否有超过 6 个月的可删除文档
4. 检查是否有断链（`mkdocs build --strict`）

### 5.3 归档

满足以下**任一**条件，归档到 `docs/archive/`：

- 计划/方案已执行完毕
- 审计报告已过时（新版本已完成）
- 进程文件（日志、临时报告）
- 超过 3 个月未更新的过程文档

归档步骤：

1. 重命名为 `{主题}-{日期}.md`
2. 移动到 `docs/archive/`
3. 从 `mkdocs.yml` nav 中移除
4. 从 `docs/README.md` 中移除链接（或标记为已归档）

### 5.4 删除

满足以下**任一**条件，直接删除：

- 纯调试输出（编译日志、测试日志、benchmark 原始输出）
- 内容已被其他文档完全覆盖
- 超过 1 年的归档文档且无历史价值
- `.txt` 文件（除非是测试数据）

---

## 6. 质量检查清单

文档提交前自检：

- [ ] 文件放在正确的目录下
- [ ] 文件名符合命名规范
- [ ] 标题层级正确，无跳级
- [ ] 所有代码块有语言标识符
- [ ] 中英文/数字之间有空格
- [ ] 内部链接使用相对路径
- [ ] 已在文档中心添加链接（如适用）
- [ ] mkdocs build 无警告
- [ ] 无 emoji（README.md 除外）
- [ ] 无临时调试数据

---

## 7. mkdocs 构建验证

```bash
# 安装依赖
pip install mkdocs-material

# 构建（严格模式，断链即报错）
mkdocs build --strict

# 本地预览
mkdocs serve
```

> **CI 现状（2026-10-10 更新）**：`mkdocs build --strict` 已由
> `.github/workflows/docs-site.yml` 纳入 CI（push/PR blocking）——本节此前的
> "doc-check job" 声称在 2026-10-10 对齐轮被证伪后补实。文档门禁双层分工：
> 源码引用悬空/计数声称 → `doc-link-guard.yml`（`scripts/check-doc-links.sh`）；
> 站点可构建性/nav 正确性 → `docs-site.yml`。链接/锚级偏差的告警分级理由见
> `mkdocs.yml` validation 段注释。`docs/README.md` 是 GitHub 门户（exclude_docs
> 排除出站点），`docs/index.md` 是站点首页。

---

## 8. 文档负责人

| 角色 | 职责 |
|------|------|
| **项目负责人** | README、roadmap、版本发布文档 |
| **技术负责人** | 架构、协议、存储引擎、检索等技术文档 |
| **安全负责人** | SECURITY、加密相关文档 |
| **社区负责人** | CODE_OF_CONDUCT、CONTRIBUTING |
| **所有贡献者** | FAQ 补充、操作文档、示例代码 |

---

## 9. 版本历史

| 版本 | 日期 | 变更 |
|------|------|------|
| v1.0 | 2026-06-26 | 初始版本，定义文档分类、命名、格式、生命周期、质量门禁 |
| v1.1 | 2026-10-10 | 文档↔代码对齐轮：目录树/维护表与实况对齐（install/changelog 移仓库根注明）；§7 修正 CI 声称（doc-check job 实不存在，门禁实况 = doc-link-guard + cargo doc）；新立 feature-inventory/crate-map.md 功能定位地图 |
