# BATCH-52 登记册（plans/design × architecture/roadmap 文档对账：12 项已实现零记载 + 7 处口径过时，2026-10-08）

- 基线：2026-10-08 工作区（BATCH-51 注释漂移清剿同日续作；触发为用户追问"架构和 roadmap 里根据 plans/design 有多少没更新"）
- 冲突规避：architecture.md（08:50）/ roadmap.md（08:48）/ ROADMAP1.md（08:32）**会话期间正被同事实时编辑**（其 diff = src/→crates/ 路径重构 + v5.16/v5.17 新行 + 钩子计数 13→14/16→18 修正）。本册只做**点状 Edit**，全部落在同事 diff 未触碰的行；已修补一处自己造成的行粘连（见 51-🟡-14 同型坑复现记录）。

## 一、对账口径

| 维度 | 事实 |
|------|------|
| plans/ 清点 | 61 篇：完成 35 / 进行 19 / 规划 4 / 状态不明 3（逐篇 file:line 状态行判定，含 HANDOFF×1 + matrix×1 + upstream-issue×3） |
| design/ 清点 | 18 篇：已实现 12（源码锚点逐条 grep 实证）/ 进行 3 / 按结论不实施 3（index-change-buffer ADR 否决、write-concurrency 方案 B 撤销、oltp-track-decision 战略文档） |
| 对照方法 | 四层：①plan 号 grep（粗筛）②功能关键词 grep（防同功能异名漏判：CellPatchSet/pax_delta/system_values/sorted run/下刷/recluster/物化视图等 30+ 关键词）③版本表行内容核对 ④架构图/入口段/缺口表逐段读 |
| 误报剔除 | roadmap 已有 v5.14/v5.15/v5.16/v5.17 行承载 plan43-47/56/mywire/plan60/61——plans 完成项**主体已被版本表覆盖**；真缺口集中在 design/ 目录（母计划外文档）与少数原子口径 |

## 二、落地修复（11 处）

| 编号 | 定级 | file:line | 现象（声称 vs 实测） | 处置 | 回归锚点 |
|------|------|-----------|---------------------|------|----------|
| 52-🟠-1 | 🟠 | 架构缺口表后补 4 行（docs/architecture.md） | **design/ 12 项已实现双文档零记载**：cell 级 delta / 冷区下刷排序 / sorted run / $vector 耐久 / OLAP 矩阵等，版本表与架构缺口表均无对应行 | 按缺口表原格式补 4 行（cell-delta 更新写放大；冷区下刷排序+sorted run；$vector 系统列；PG OLAP 矩阵），各带 file:line 锚点与 design 文档链接 | 4 行锚点全部 grep 实证（delta.rs:310/323、mod.rs:312、value.rs:455、sys_sidecar.rs、ordered_set_udaf.rs） |
| 52-🟠-2 | 🟠 | 入口段（docs/architecture.md:29,123,RESP 段后） | 入口口径停在"三种方式"（/mcp、/dsqp、/sql）——五协议面（+RESP plan43、+pgwire plan43/47、+mywire 2026-10-06）中后 three 线协议面在架构文档仅 crate 表有名字，入口段/数据流图零说明 | :29 改五协议面表述；ASCII 图入口行加"线协议(/resp,/pgwire,/mywire)"；RESP 段后补 pgwire/mywire 两小节（pgbench 958.6 vs 930.2 反超、mywire 点查 13→2.9ms，数字引自 roadmap v5.16 行同源口径） | crate 31 个实测（Cargo.toml members 31 = ls 31 目录）；pks-mywire/pks-pgwire 存在 |
| 52-🟠-3 | 🟠 | docs/architecture.md:136（ASCII 架构图 L0 层） | "13 个钩子挂载点（写路径 10 + 读路径 3）"——trait 实测 14（写 11 含 before_gate_many）。同事 10-08 轮改了正文两处（:72 与 :150 段）**漏改 ASCII 图** | 改"14 个（写 11 含 before_gate_many + 读 3）" | 同 BATCH-51-1 实测口径 |
| 52-🟠-4 | 🟠 | docs/architecture.md:75（覆盖面现状注） | "写路径 10 挂载点全在役"——写路径实 11 | 改 11 并注明含 before_gate_many | 同 |
| 52-🟡-5 | 🟡 | docs/architecture.md:143（crate 边界段） | "29 个成员 crate"——Cargo.toml members 实测 **31**（+pks-deterministic-sim 2026-09-28、+pks-mywire 2026-10-06）；roadmap 10-08 注记已修正但架构段未同步 | 改 31 并把 crate 演进史补全（27→29→31 三个时点） | `grep -c '"crates/' Cargo.toml` = 31 与 `ls -d crates/*/` = 31 双实证 |
| 52-🟡-6 | 🟡 | docs/roadmap.md:1029（v5.4 版本行）+ :1459（ASCII 行） | "统一 PksHook trait（**10 挂载点 + 9 插件**）"——同文件 10-08 对账注记刚改成 14/18，版本行与 ASCII 行**自相矛盾未随动** | 两处同改 14+18（版本行加注"按 2026-10-08 grep 实证回填"） | 同 BATCH-51：trait 14 方法、33 impl 减 15 测试 = 18 生产 |
| 52-🟡-7 | 🟡 | docs/roadmap.md:333（DBSP 论文行） | "materialized_view.rs [Partial]：投影/过滤/聚合增量维护"——双过时：plan34 拆分后路径已是 `crates/pks-matview`；combo-route-execution-20261003 起物化视图**全链路**（router MATERIALIZED: marker + tests/olap_matview_tests） | 改 `crates/pks-matview` [Full] + 全链路接线说明 | mod.rs:1-14 增量维护自述；route.rs:912-915 MATERIALIZED: marker |
| 52-🟡-8 | 🟡 | docs/roadmap.md（Plan 10 总结前） | 版本表对 design/ 12 项已实现工作无任何承载行 | 插入"design/ 已实现项对账登记（BATCH-52）"注记块：12 项逐条一句话+收益数字+design 文档名，3 项不实施附 ADR/撤销理由 | 与 52-1 同源实证 |
| 52-🔵-9 | 🔵 | 本册过程记录 | **Edit 吞换行复现**：52-8 首次插入时 old_string 多带尾部换行，造成"计划文档/依赖"两行粘连——正是 AGENTS.md 跨仓经验"Edit 吞换行造成行粘连"的同型复现 | 下一 Edit 用粘连态全文作 old_string 一次性修复并补救插入；修复后 Python 读回验证 UTF-8 与结构完好 | sed 复核两行分离 + py 探针（5 探针全 True） |

## 三、验真登记（不修）

| 对象 | 判定 |
|------|------|
| plans 完成 35 篇的版本表覆盖 | v2.0–v5.17 行 + 论文采纳表主体覆盖（plan27→v2.5/v2.6 列直旋、plan29→流式执行在 executor 层、plan30→架构存储节 plan30 锚、plan40→v5.4 行+架构段）。**版本号≠plan 号但内容在位**，不计缺口 |
| roadmap v5.17 行内容 | plan60/61 P0+P1.1+P1.2 归类均在位（与 git log 今日三提交一致），无需补 |
| architecture.md 分布式/缺口表其余行 | 14/18 口径、热区上提、投机列拼装均为 2026-09~10 新态，无过时 |
| ROADMAP1.md | 全阶段技术审计报告性质（论文清单/生态 crate 清单），与 plans/design 实现态非同一维度，本轮不纳入对账面 |
| plan41-test-arsenal-godview / plan41.1-crate-cov-files / rmcp-wave-b-migration-guide | plans 清点中"状态不明"3 篇：拆分歧 stub、纯扫描快照、方案被推翻——均无实现面可对账，不构成文档缺口 |

## 四、举一反三

- **"注释漂移"与"文档漂移"同源不同株**：BATCH-51 修的是代码注释与代码的漂移，本册是**文档与实现的漂移**——同一机制（枚举/计数膨胀后只修被告发处）。v5.4 行"10 挂载点"与代码注释"九个挂载点"是同一漂移的两个载体；修代码注释时若不同源 grep 文档，就会重蹈 BATCH-13"只修被告发那一行"覆辙。**建议后续批次：任何计数口径修正必须 `grep -rn "N 挂载点\|N 变体" docs/ crates/` 双域同修**。
- **ASCII 图是被遗忘的角落**：同事 10-08 轮修正了 architecture 正文与表格 4 处钩子计数，ASCII 架构图（:136）与"覆盖面现状"注（:75）未动——图/表格外的散点注记是文档漂移高发区，机械 grep 能cover（本次即靠"13 挂载点"残留 grep 抓出）。
- **design/ 目录无母计划挂靠**：12 项已实现工作全部只在 design/ 自述，版本表/架构无承载——不是任何人的错（design 文档本身规范），但造成"实现静静发生、汇总文档无感"。已用本册 52-1/52-8 补登闭环；后续 design 新篇落地时应在版本表或缺口表留一行（runbook 类可归 operations）。
- **版本表与注记的矛盾型漂移最危险**：v5.4 行（10+9）vs 同文件 10-08 注记（14/18）——两行都对不上代码，但互相矛盾会让审核者先怀疑注记。同文件多口径并存时以"最新实证注记"为准回填旧行。

## 五、WIP 冲突与回归

- 同事实时编辑三文档（08:32–08:50 三次 mtime）；本册 11 处编辑全部点状、无整段重写，与同事 diff 行零重叠（逐行核对 git diff 后落笔）。
- 回归：纯 markdown 编辑无编译面；结构性回归 = grep 终检（"10 挂载点/13 挂载点/29 个成员"在两文档残留 = 0）+ Python UTF-8/结构探针 + 同事若继续编辑同文件，冲突面限于相邻行，git 三方合并可解。
- 待办挂账：ROADMAP1.md 未纳入对账面（维度不同，如用户要求可单独一轮）。
