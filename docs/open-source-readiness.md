# 开源就绪核查（实测版，2026-10-21）

> 本文只记录**可复核的事实**与**明确标注的判断**。每条"事实"附命令或
> 文件路径；无法从代码/仓库验证的结论单独放在 §五，不混入事实清单。

## 一、本次实测结论（均已跑命令复核）

| # | 事项 | 实测结果 | 复核命令 |
|---|---|---|---|
| 1 | 工作区 crate 许可证 | **改前** `cargo deny check licenses` = FAILED：27 个 workspace crate 无 `license` 字段 + `libbz2-rs-sys` 的 `bzip2-1.0.6` 被拒；**已修**：31 个 Cargo.toml 补 `license = "Apache-2.0"`、deny.toml allow 增 bzip2 例外 → 现 **licenses ok** | `cargo deny check licenses` |
| 2 | 仓库内语料构成 | `git ls-files corpus` = **240 文件**：pg-regress-slt 210 / pgvector-slt 14 / pks-native 16 | `git ls-files corpus \| awk -F/ '{print $2}' \| sort \| uniq -c` |
| 3 | 私有外部语料是否入库 | 本机 `corpus/` 下存在 mysql-mtr / tidb-mtr 十余个目录，但 **0 个被跟踪**（`.gitignore` 为 `/corpus/*` + 三个白名单例外） | `git ls-files \| grep -ci mysql-mtr` → 0 |
| 4 | 语料防空守卫 | 新增 `scripts/check-corpus-allowlist.sh`（含正则自检）+ `.github/workflows/corpus-allowlist-guard.yml`；实跑通过 | `bash scripts/check-corpus-allowlist.sh` → OK, 240 |
| 5 | 本机绝对路径（跟踪文件） | **168** 个非 docs 跟踪文件命中（`.cargo/config.toml`、3 个 workflow 注释、benches 脚本、若干测试）；另有 **96** 个文件含 `file:///f:/datachain/...` doc 链接 | `git grep -l -E "F:[\\/]\|D:[\\/]\|pks-cache\|datachain" -- 'crates/**' '*.toml' ...` |
| 6 | 构建配置钉死本机环境 | `.cargo/config.toml`：`target-dir=D:/pks-cache/pks-db/target`、`TEMP/TMP` 同盘、`linker=C:/.../VS18/Insiders/...link.exe` → 社区机器不可构建 | `cat .cargo/config.toml` |
| 7 | 内部信息与对外文档混杂 | `AGENTS.md`、`docs/audit*/`、`docs/archive/`、`docs/reports/` 含同事 WIP、机器内存、翻车复盘；对外联系方式散落（`security@pks-db.io`、`512157407@qq.com`） | `git grep -n -E "[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}" -- docs AGENTS.md` |
| 8 | 仓库规模 | 33,984 个跟踪文件；`.git` 约 113MB | `git ls-files \| wc -l` / `du -sh .git` |
| 9 | TPC-H 产物 | 跟踪 bench 代码与 gap 分析；未发现带成绩的报告被跟踪 | `git ls-files \| grep -i tpch` |
| 10 | 根许可与仓库元数据 | 根 `Cargo.toml`：`license = "Apache-2.0"`、`repository = github.com/lxc157407/pks-db`；`LICENSE` 存在 | `grep -nE "^(license\|repository)" Cargo.toml` |

## 二、公开前必须处理（Must）

| 项 | 现状 | 动作 |
|---|---|---|
| M1 构建配置脱敏 | `.cargo/config.toml` 钉死 D 盘与 VS18 linker | 公开仓改用 `.cargo/config.toml.example`（已提供）；本机配置不入库 |
| M2 语料守卫 | 已落地脚本 + CI | 保持；新语料目录只能走白名单评审 |
| M3 第三方声明 | 已落地 `docs/THIRD_PARTY_NOTICES.md`（PostgreSQL License 全文 + pgvector/bzip2 说明） | 保持；依赖变更时重跑 `cargo deny check licenses` |
| M4 内部文档切分 | AGENTS.md / docs/audit* / archive / reports 含内部信息 | 公开仓移除或重写为对外工程报告；对外文档只用 USER_GUIDE/architecture/compatibility-matrix 等 |
| M5 本机路径清理 | 168 个非 docs 文件 + 96 个 `file:///f:` 链接 | `file:///f:` 链接批量改为仓库相对路径；测试/脚本内的绝对路径改为临时目录或相对路径 |

## 三、已具备的治理/文档（实测，勿重复补）

| 项 | 实测路径 | 规模/要点 |
|---|---|---|
| 贡献指南 | `CONTRIBUTING.md` / `CONTRIBUTING.en.md` | 23KB / 18.8KB；含流程、代码规范、CLA、测试组织 |
| 安全政策 | `SECURITY.md` | 20.4KB；漏洞报告渠道 + 响应承诺 |
| 行为准则 | `CODE_OF_CONDUCT.md` | 10.4KB |
| 路线图 | `docs/roadmap.md`（维护中，README 文档区已链接）+ `docs/ROADMAP1.md`（历史快照，文内自述勿作现状依据） | 124KB 版本表 |
| 快速开始 | README `## 快速开始`（第 168 行） | 编译/裁剪/三步健康检查；无本机路径 |
| 安装指南与支持矩阵 | `INSTALL.md` | 第 28 行起：Linux/macOS/Windows 平台矩阵 + 各平台步骤 |
| 3 分钟上手 | `QUICKSTART.md` | 339 行，README 文档区已链接 |
| justfile | `justfile` | 存在（README 引用的 just 目标可用） |

## 四、仍建议处理（实测发现，非"缺失"类）

- **仓库地址不一致**：根 `Cargo.toml` 的 `repository = github.com/lxc512157407/pks-db`，
  而 SECURITY/CONTRIBUTING 等文档统一写 `github.com/pks-db/pks-db`（6 处）——
  公开前必须统一，否则 Advisory/PR/Issue 链接全部指向不存在的仓库。
- **安全报告渠道互相矛盾**：`SECURITY.md` 用 `security@pks-db.org` +
  `pks-db.org/pgp/...`（PGP 指纹呈占位形态 `1A2B 3C4D...`）+
  `512157407@qq.com`；`GOVERNANCE.md` 用 `security@pks-db.io`；`TROUBLESHOOTING.md`
  用 QQ 邮箱。公开前确定唯一渠道，PGP 指纹要么换成真实密钥要么删。
- **README 快速开始位置**：位于第 8 节（架构之后），对外可考虑前移——这是 UX 建议，
  不是缺失。
- workflow 注释里的 `D:/pks-cache` 字样清理（当前仅注释，不影响运行）。
- TPC-H 相关对外成绩发布前做商标/合规确认（内部报告可保留）。

## 五、判断类结论（明确标注：非代码可验证）

以下内容基于行业经验与仓库现状推断，**不是**本次实测事实，不应作为
决策依据直接引用：

- "通用数据库市场没有客户"、"社区维护存储引擎缺成功先例"——市场判断；
- "嵌入 AI 原生 / 国密信创是可行楔子"——方向判断；
- "语义磨平度 ~55%"——引自 `docs/feature-inventory/traditional-feature-matrix.md`，
  该数字本身来自 v16 指纹归类，未在本次核查中独立复算；
- "pg-regress 16-18%"——来自 B94 台账（旧语料口径），按 BATCH-93/105 的
  口径警告，不能外推到当前语料。

## 六、此前说法的事实核查（回应"多少是真的"）

| 此前说法 | 核查结果 |
|---|---|
| "MySQL MTR 语料 GPL，入仓有传染风险" | **错误**：本仓 0 个 MTR 文件被跟踪；私有语料库运行时提供。已纠正并加守卫 |
| "PG 语料需要版权声明" | **正确**：pg-regress-slt/pgvector-slt 为 PG License 衍生，已补 `docs/THIRD_PARTY_NOTICES.md` |
| "crate 缺 license 会让开源审查卡住" | **正确且已实测**：27 个 crate 缺失，cargo-deny 直接 FAILED；已修至 ok |
| "仓库钉死本机工具链" | **正确**：`.cargo/config.toml` 的 D 盘与 VS18 linker 实锚 |
| "doc 里有本机路径" | **正确且量化**：168 个非 docs 文件 + 96 个 `file:///f:` 链接 |
| "不会有多少客户" / "社区维护很难" | **判断，非事实**；本次未做任何市场验证 |
| "需要补 CONTRIBUTING / SECURITY / CODE_OF_CONDUCT / 路线图 / README 快速开始 / 支持矩阵" | **错误（未查就建议）**：全部已存在——CONTRIBUTING(.en)、SECURITY、CODE_OF_CONDUCT、docs/ROADMAP1.md、README `## 快速开始`、INSTALL.md 平台矩阵、QUICKSTART.md。真实问题是仓库地址与安全渠道不一致（见 §四）。另：本条初稿还误称"路线图未上 README"——实际 README 文档区已链接 docs/roadmap.md，是我 grep 只用了大写 ROADMAP 的检索错误 |
