# Plan 25 — 开源前质量冲刺方案（零冲突协调版）

> 制定日期：2026-08-21。**v3**：B2-1 默认改为"恢复回归编译"（用户拍板：测试资产不可弃）、
> B0-4 定向为多语言架构（错误码+翻译目录，PostgreSQL lc_messages 模式）。v2 修正记录保留于文末。

## 0. 结论先行

- 不会被喷为"屎山"：硬指标（clippy 阻断门禁 / 错误链类型化 / TPC-H 22/22 / CI 30+ 门禁）已过线。
- 会被喷的点 = 表面观感残余 + 测试债真相（G0，处置方向已定：**恢复回归，不默认移出**）。
- 错误消息政策方向已定：**多语言（英文源码 + 错误码 + zh_CN 翻译目录）**，见 B0-4。

## 1. 现状基线（2026-08-21 实测）

| # | 项 | 实测数据 | 定性 |
|:--:|:---|:---|:---|
| G0 | 测试债真相 | 92 个 bughunt 文件零编译路径（Cargo.toml 0 引用、无 main.rs、coverage 脚本显式排除）。**探测结论**：`tests/bughunt/` 51 个全为 `use crate::` 单元测试式（迁回 src/ 即恢复）；`tests/audit_archive/` 95 个中 87 个已为 `use pks_db::` 集成式（[[test]] 门控即恢复） | **杀伤力第一，但可恢复** |
| G1 | 测试套件绿 | lib-test 69 pre-existing（多为同事 mcp WIP）+ 22 并发失败 + 4 个 `.disabled`（CI/脚本零引用） | 高 |
| G2 | 错误消息语言 | 510 处中文 `format!`（单行下限）；断言中文的测试文件 428 个中 331 个在归档区、**活跃 97**；`src/error.rs` 无错误码字段（已核） | 结构性改造 |
| G3 | 审计处置注释 | 757 行 / 312 文件（storage 174、executor 38、crypto 25、mcp 12…） | **保留并规范化**（用户硬规则：处置注释必须留在源码防重复统计） |
| G4 | clippy 门禁 | 已存在（ci.yml:69,72,463 + publish.yml:268）。真缺口 = 未提交代码盲区 | 非缺口 |
| G5 | 仓库观感 | tests/ 根目录内部 md×2、根级 `.disabled`×2、`AGENTS.md` 内部纪律、`docs/数据库协议相关.zip`（51KB 已跟踪） | 第一印象分 |
| G6 | 性能定位 | README:276-299 已有基线章节（600K、中位 600ms、DuckDB 对比+诚实标注）；叙事在 market-positioning.md | 仅缺英文版+刷新 |
| ✅ | 五债闭合 | src/ bughunt=0、unimplemented!/todo!=0、注释撒谎 grep=0、错误链 17 处业务语义合法、rpc.rs postcard 已修（待后台 check） | 达标 |

## 2. 防冲突机制（铁律，不变）

1. **所有权分区表**（批次内禁触，直到对应提交落地）：`src/mcp/*`、`storage_pax_compress*`、`tests/{rmcp_spike_smoke,tpch_divergent_queries_repro,dsqp_metamorphic}`、`benches/tpch_bench.rs`、`.github/workflows/ci.yml`、`Cargo.toml`。
2. **动文件前双查**：`git status` + `tasklist`（rustc 编译 `pks_db` 窗口内不动源码）。
3. **批次 = 单一关注点 + 独立 commit**；只增不改优先。
4. **收尾验证**：`cargo check --lib --offline`（CARGO_BUILD_JOBS=4）；禁全量 `cargo test --lib`。

## 3. 批次计划（v3）

### P0 — 零冲突批次（纯新增）

| 批 | 内容 | 交付物 |
|:--:|:---|:---|
| B0-1 | 本方案文档 | `docs/plans/plan25.md` ✅ |
| B0-2 | 提交前 clippy 纪律（不建新 CI）：后台复验结果归入；同事 WIP 告警登记不代改 | 复验报告 |
| B0-3 | 开源检查清单（引用既有资产：rfcs/0001、releases/*、market-positioning、TECH_DEBT_REMEDIATION_PLAN） | `docs/opensource-readiness.md` |
| B0-4 | 多语言架构设计稿：**方案 A 已确认（用户拍板）**——英文源码串 + `PksError` 错误码字段 + zh_CN 翻译目录（PostgreSQL lc_messages 模式） | `docs/i18n-design.md` ✅ |

### P1 — 机械清理批次（grep 驱动；双查后分批；排除同事域）

| 批 | 内容 | 规模 |
|:--:|:---|:---|
| B1-1 | 审计处置注释**规范化**（不删除——用户硬规则 2026-08-10：处置注释必须留在源码） | ✅ 全部完成：AUDIT-SOP 铁律9 文档化 + 21 处"审计报告声称"辩护措辞中性化（15 文件，"声称/失实"残留 = 0） |
| B1-2 | `tests/` 根目录内部产物归档 | `FINAL_SUMMARY.md`、`test-willing.md` → `docs/audit-reports/`（git mv + 修引用） |
| B1-3 | `.disabled` 处置 | 根目录 2 个 → `tests/audit_archive/`（CI/脚本引用=0 已核） |
| B1-4 | 本机生成物 | 删根目录 `bench_gpu_report.md`（.gitignore:129） |
| B1-5 | 仓库二进制/内部文档 | `docs/数据库协议相关.zip` ✅ 已移除（注意：git 历史仍含副本，发布前需决定是否历史重写/新仓库起步）；`AGENTS.md` 公开前处理（决策项） |

### P2 — 高协调批次

| 批 | 内容 | 前置条件 |
|:--:|:---|:---|
| B2-1★ | **恢复回归编译（默认不移出）**，分两路：① `tests/bughunt/` 51 个 → 迁回 src/ 原模块（git mv 回 + 恢复 `#[cfg(test)] mod` 声明 + **改语义名**）；② `tests/audit_archive/` 87 个集成式 → `[[test]]`+required-features 门控恢复 | ✅ ②集成批完成+运行时验证（2026-08-21）：87 条 `[[test]]` name+path 注册（manual-bench 门控），442→529 targets；**全测试面编译 0 errors**（lib+529 targets+bins）。恢复回归当场挖出并修平 3 组预存在错：① `cios_bench` E0583（`[[path]]` 漏写+import 错路径+可见性）→ 修复后 19/19 绿，又挖出 **SM9_N0_INV 手抄错常量真 bug**（0x9E66..≠真值 0x892b..，改 `cios_core::montgomery_n0_inv` 同源，生产路径无恙）；② Decimal128 枚举二参化漂移（3 文件补 scale 参数）→ 挖出 **`fill_decimal128` 丢 scale 真 bug**（types.rs 恒返回 scale=0，已修，53/53 绿）；③ `sm9_field_algebra_tests` 引用未导出 baseline → 补 pub use 链。另 columnar_type_system_tests 10 个从出生即红的断言（窄类型归一化期望 vs B 方案 typed buffer 保留窄类型的既定设计）对齐现语义，48/48 绿。①单元批完成（2026-08-22）：51 个全部 git mv 回原位 + 语义改名（撞名组按主题区分：aeris 精度版/bloom 精度版等；与既有同名不同物的 3 个加轮次后缀 zone_map_round09/zset_view_round16/cli_round17）+ 6 个 mod.rs 插回 `#[cfg(test)]` 声明（storage 42/vector 6+vector-search 门控/bitcask·protocol·cli 各 1）+ **编译 0 errors**（check --lib --tests 44s，API 零漂移）；分域运行验证：aeris 25/25、crdt 67/67、bloom+quotient 229/229 全绿（多 filter 合并批栈溢出 0xC00000FD 待二分定位）。分域批续推（2026-08-23，🔴-18.99/S23.1 fail-closed 后首个全 DML 域）：kg_ops 35/35 + dispatch_boundary 30/30 + graph 域 416/416——挖出 **`verify_entity_table` Kg* 6 操作白名单遗漏生产 bug**（kg_ops.rs 动态建图不走 entity_graph 表，首次 KgAddTriple 即 TableNotFound；dispatch.rs 白名单补 6 操作修复）+ fail-closed 适配（execute_as_admin helper 36 处）；hybrid_search 66、quotient_filter 130、columnar_store 177、bloom_precision 20、crdt 190、text_dedup 57、pipeline_condition 64/64（3 断言修正：tests/ 无 [[test]] 注册的历史盲区测试首次真跑暴露出生即红，对齐 035344d6 实现语义）。余批 value_compress/bitcask 家族/cli×2/vector 待同事 WIP 编译窗口。**意外收获**：test-naming 门禁空转 no-op 已修活（+前缀禁令+67 存量基线豁免，负向验证过）。**尾批完成（2026-08-23）**：value_compress 44/44 + bitcask 家族 310/310 + cli 域 100/102（2 红 = round17 路径泄漏预存在，铁律 19 生产 issue 非翻译引起）+ round30 21/21；**vector/auto_embed 域收尾（2026-08-23）**：合并批（vector+auto_embed+distance_neon+plan4）**613/613 全绿**（8 ignored），共 17 红定性修复——① **`PassthroughProvider::embed_batch` override 违约生产修复**（返回 0 向量违反"每文本一向量"trait 契约，调用方 zip 错位；删 override 走默认逐文本映射，生产调用仅 bench 一处不可达；孪生断言 passthrough_provider_embed_batch_multiple 自身注释与断言矛盾，对齐契约）；② DummyProvider 固定 salt 语义对齐 ×3（a25df928 🔴-2 后"跨实例不同向量"断言出生即红，固定 salt 是防重启后 $vector 不可比较的既定设计）；③ RemoteProvider B127 fail-closed 断言适配 ×3（无 remote-embed feature 时 embed 一律 Err，原"缓存命中/SSRF 消息中文臂"断言从 Result 化起就不可达）；④ distance_neon 内积口径 -dot 修正 + 余弦 [0,2] 边界 epsilon（平行向量浮点舍入 -1.19e-7）+ 相同向量余弦容差断言（5.96e-8 = f32 2^-24 舍入）；⑤ hnsw r10 短 query 降级语义对齐（078529ba BATCH16-🔴-3 降级精确搜索后"返回空"断言出生即红）；⑥ unicode 变体测试索引笔误（vecs[4]→vecs[3]）；⑦ plan4 fail-closed 适配（super_admin scope 包装）。**B2-1 至此全部 22 个分域批收口** |
| B2-2 | 错误消息多语言迁移：错误码枚举（`PksError::code()`，S1 ✅ 已随 6ce52a04 入库）→ 生产串英文化 → zh_CN 目录 → **断言改错误码**（97 活跃 + 恢复回归的归档区） | ✅ 方案 A 已确认；✅ S2 盘点完成（488 串/113 文件，mcp 域 47 串 defer，净可执行 441 → [plan25-i18n-s2-inventory.md](plan25-i18n-s2-inventory.md)）；**S2 执行进行中**：i18n 基建落地（`src/i18n/`：`include_str!` 编译期 TSV 目录 + `translate()` 回填 + miss 降级英文，2 单测绿）+ **批 1 完成**（plugin/embedding_impl 72 处 + executor/storage auto_embed 14 处 = 86 处英文化，zh_CN.tsv 36 条目，残留 0；"通义"/"字节"等用户输入别名是数据不译）+ **批 2 完成**（executor 主链路 302 唯一串/375 行/48 文件英文化，tsv +300；**口径修正：PksError 普通字面量与 format! 串并重，实际量远超盘点 488**；check --lib 0 errors；测试断言 grep 全量核验零破坏）；**批 3（storage 域）完成（2026-09-06 全量验证回填：实际执行早于本文标记）**：盘点 287 串 + 字典 278 条就绪（tokenizer 分词词典/厂商别名/死文件剔除；`vector/tests/` 目录 cfg(test) 门控识别；3 处测试断言同步修方案已核：round31 "创建成功"×4/learned_index "范围扫描"/vector_persist "无效的 PKSV"）；**2026-09-06 实测 crates/pks-storage 非 test 文件中文 format! 与非注释中文串均 = 0——批 3 已执行完毕，原"就绪待执行"表述滞后于代码**；**批 4 完成（2026-08-23）**：plugin 8 串 + distributed fmt 25 串 + sql_compat 38 串英文化（含事务消息/txn_id 错误 + sql_cross_request_txn_tests 断言同步 5 处）；distributed plain 119 = tracing 日志串按策略不译（与 storage 批同口径）；zh_CN.tsv 累计 756 行，占位符保序校验 0 bad；i18n 2/2 + plugin_registry 55/55 + sql_ 111/113 绿（2 红 = 预存在 nosql $ne null 路由，B2-3 owner 域）；**批 7（datafusion 域）完成（2026-08-23）**：117 串英文化（44 fmt + 73 plain-ERR；49 处 tracing 按口径不译，含新文件 pks_scan_exec.rs 4 串），16 文件全替换 + 同步面 3 处（verification.rs:323 生产自匹配"行数不一致"改英文臂 + 内部测试 2 处 + plan29_scan_exec_parity.rs:314 断言）；zh_CN.tsv 904 行 0 重复 0 占位符失配；check --lib 0 errors（40s）。**批 8（error.rs 专门批）完成（2026-09-06 全量验证回填：实际执行早于本文标记）**：plan34 迁移后 error.rs 已瘦身至 crates/pks-common/error.rs 29 中文模板/307 行；断言耦合面实测 src 测试模块 19 处 + tests/ 135 处 = 154 处需同步（表不存在 39/类型不匹配 45/字段不存在 25/IO 错误 16 为大头）；**2026-09-06 实测 error.rs 生产错误消息已全英文（29 模板 0 残留，残留中文仅 4 处注释 + 2 处测试断言）——批 8 已执行完毕**。B2-2 尾账（2026-09-06）：datafusion 域漏网 1 串（`pks_provider.rs` `scan_filtered(全表)`，漏网原因=批 7 后新增/未入盘点）已英文化收口；S3"断言改错误码"批次仍开放 |
| B2-3 | 测试套件绿收尾（69+22 pre-existing） | 同事 mcp WIP 落地后 owner 各自修 |
| B2-4 | README 英文版 + 性能数据定期刷新（以 README 现值为准：中位 600ms） | ✅ [README.en.md](../../README.en.md) 已建（数字照抄中文现值）+ 双语切换链接；主版本哪个当首页 = 发布期拍板 |
| B2-5 | 英文贡献指南/架构文档导读 | ✅ 全部完成（2026-08-21）：中文 CONTRIBUTING 修复（去 2 段整段重复 799→712 行、4 空表处理、铁律表改指各专题文档真实条目、删 `.trae` 死链与 28/26 矛盾计数、`main`→`master`、CI 表填 12 真实 workflow、相对链接死链=0）+ [CONTRIBUTING.en.md](../../CONTRIBUTING.en.md) 全译（基于修复后状态，链接零死链）+ 双语切换链接互挂 |

### P3 — 制度固化（核对既有，不新建）

- clippy 阻断、五债 grep 门禁、月度 perf：均已存在，仅核对覆盖矩阵。
- RFC（rfcs/0001）、发布策略（releases/*）：已存在，核对一致性。
- ✅ 测试命名规范（禁 bughunt/debug/diagnostic 前缀）+ 错误消息 i18n 政策已写入 CONTRIBUTING（§3 错误处理 / §4 测试规范，2026-08-21）。

## 4. 验收标准（量化，v3）

| # | 指标 | 目标值 |
|:--:|:---|:---|
| 1 | clone 后编译与测试 | `cargo check --lib --tests --all-features` 0 errors；CI 全绿；`.disabled`=0 或全在 audit_archive |
| 2 | 错误消息 | 全部错误有稳定错误码；显示语言可切（zh_CN 默认 + en 源码）；测试断言改码不匹配文本 |
| 3 | 审计注释 | src 内 BATCH/🔴🟠🟡 残留 = 0 |
| 4 | 测试债 | **92 个 bughunt 文件 100% 有回归归属**：恢复编译（src 单元测试或 [[test]] 门控）或进豁免清单；`find tests src -name 'bughunt*'` = 0（靠语义改名达成，非靠移出） |
| 5 | 仓库卫生 | 无 zip/二进制产物、无内部 md 于 tests/ 根、AGENTS.md 发布态已处理 |
| 6 | 定位 | README 英文版上线；benchmark 数据有刷新日期；引用 market-positioning.md 叙事 |

## 5. 风险登记

| 风险 | 触发信号 | 规避 |
|:---|:---|:---|
| 与同事同文件改动 | `git status` 脏 | 双查后顺延 |
| 同事构建被打断 | rustc 编译 `pks_db` | 依赖编译窗口动源码 |
| B2-1 迁回 src/ 增加 lib test 编译量 | 编译时长/CI 超时 | 分批迁回 + 语义名；segfault 场景禁全量本机 lib test（既有纪律） |
| 错误码迁移期测试破碎 | 断言改码与串改不同步 | 先码后串：错误码先行落地，串英文化随后，断言改码在串改动同一 PR |
| 翻译目录漂移 | 中英文本不同步 | msgid=英文原文唯一键 + CI 完整性检查（zh_CN 目录覆盖全部 msgid） |

## 6. 当前挂起项（自动跟进）

- 后台验证链：等 cargo/rustc 排空 → `cargo check --lib --offline` + `cargo clippy --lib --offline`（验证 rpc.rs 修复 + 全树 clippy 现状）。

## 修订记录

- v1（2026-08-21）：初版。
- v2（2026-08-21）：上帝视角复核——修正 3 处失实（clippy 门禁已存在 / README benchmark 已有 / 迁移实为移出构建）、数字修正（97+331、600ms）、补齐遗漏（G0 处置、AGENTS.md、zip、WIP 清点）、对齐既有资产。
- v3（2026-08-21）：用户两拍板——① 92 文件不默认移出，改为恢复回归编译（探测：51 单元式迁回 src/、87 集成式 [[test]] 恢复）；② 错误消息走多语言架构（英文源码 + 错误码 + zh_CN 目录），B2-2 改为"先码后串"迁移。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`be45095bf`（Batch 3 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-ai/Cargo.toml:4`
  - `crates/pks-config/Cargo.toml:4`
  - `crates/pks-datafusion/Cargo.toml:4`
- **登记册 note**：doc 实证：10✅（弱 hash，建议 owner 补登）；含所有权分区表
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

