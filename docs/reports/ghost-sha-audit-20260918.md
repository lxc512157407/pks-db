# 幽灵 commit 引用全仓审计报告（2026-09-18）

> 背景与授权：值班期间发现 persist.rs 注释引用不存在的 commit `b78f59c7`，用户拍板"发现就修"。审计范围由此扩展为全仓（crates/、root src/、docs/plans/）。

---

## 一、根因（已实证）

**2026-08 中下旬一次 git 历史重写（rebase/重导入）**。重写点之前的原始 commit 在当前对象库中全部不存在，等价改动以新 sha 存活。

证据链：

| # | 证据 | 结果 |
|---|------|------|
| 1 | 仓库非 shallow（`rev-parse --is-shallow-repository`=false），对象库完整（约 4.7 万对象），reflog 零命中 | 排除历史裁剪 |
| 2 | docs/plans 抽样死亡密度：plan34 文档 **60/62**、plan26 **30/30**、plan24 **4/4** | 整体死亡，非逐个乌龙 |
| 3 | 同一 sha 跨文件复现（`47c1fd78` 在 engine 4 处、`8303822c` 在 3 个测试文件、`2a0f4de6` 在 viewcodes 39 处） | 引用同一原史，非孤立笔误 |
| 4 | 叙事关键词反查到重写后替身 commit：🔴-18.99 档 → `473ecc2f`/`8cd97ff8`；clippy 清偿档 → `3a35cd71`/`d752482b` | 等价改动以新 sha 存在 |
| 5 | `git log --reverse` 头部：v0.1.0/v0.2.0/v0.3.0 同日（2026-06-04）连提 | 仓库本身有再导入边界，06-04 前另有源头 |

**推论**：凡引用重写点前 commit 的注释/台账，其 sha 均失效，但**叙事与现存代码/测试可独立验证**的，事实内容仍然成立。

## 二、方法

Python 扫描注释/正文中的 7~10 位 hex token → `git cat-file -t` 逐个验存在性 → 人工剔除数字字面量误报（Unix 时间戳 946684800/1672531200、素数 1000000007、2^24=16777216、IP 整数 2130706433、日期 2026xxxx、LCG 常数 1103515245 等）。

## 三、清单与处置

### 3.1 crates/（已处置 ✅）

| sha | 站点 | 性质 | 处置 |
|-----|------|------|------|
| b78f59c7 | pks-vector persist.rs:100 | 叙事假（"修复"从未发生，sync_all 自 de85cc54 即有） | 注释重写（非追加标记） |
| 078529ba | hnsw_budget_pq_rerank_boundary_tests.rs:84 | 仅 id 不可证 | `〔sha 验伪 2026-09-18〕` |
| 3df4548c | pks-common project.rs:4、pks-datafusion mapping_engine.rs:21 | 同上 | 同上 |
| 47c1fd78 | pks-engine builder.rs:568、engine_config.rs:172、lib.rs:330/1283 | 同上（F1 修复实体在，plan41 §13 有实证记录） | 同上 |
| 495d077b | pks-datafusion router.rs:1738 | 同上 | 同上 |
| 614c28b0 | pks-auth column_security.rs:365 | 同上（🔴-18.99，日期+计划 id 可独立锚定） | 同上 |
| 8303822c | pks-executor concurrency_*_tests.rs ×3 | 同上 | 同上 |
| e326611c | pks-obs monitoring/mod.rs:17 | 同上 | 同上 |
| e4fdecfd | pks-auth rbac/model.rs:268 | 同上 | 同上 |

小计：**15 站点/14 文件已标记**（含 ttl_bridge.rs:3，2026-09-18 晚补标——同事 WIP 钩子在文件尾部，与本标记零交叠，编译门绿）。

### 3.2 root src/（部分处置 ✅）

| 位置 | 处置 |
|------|------|
| src/engine_tests.rs:47（614c28b0） | 已标记 ✅（注释行，编译惰性） |
| src/docs/viewcodes/*.md（2a0f4de6×39、1f6030f、637797c、d21e53fa×5、614c28b0） | **不内联标记**——系历史审计报告的文档副本，由本中央报告统一收口 |

### 3.3 docs/plans/（中央收口，不内联标记）

137 个引用分布约 20 个 plan 台账（plan24~plan49 + 本值班日志/审计记录）。台账为 append-only 历史记录，逐处内联标记属噪音。**本报告即统一更正记录**：上述文件中凡引用重写点前 commit 的 sha，一律视为"原史引用（已失效）"，其叙事需按本报告第一节推论独立验证后采信。

**豁免**（非 commit 引用，勿再扫报）：plan41.1-night-watch.md 与本报告中的 sha 系审计取证记录；1788567862 等为 Unix 时间戳。

## 四、验证

- crates/ 14 处标记：git diff 字节级校验 +14/-14 全为注释行（0 代码行）
- 编译门：7 受影响 crate `cargo check --lib` 联查绿（2m31s，独立 target 目录，零 error）
- src/engine_tests.rs：注释行（`///` 文档行）编译惰性；root 包 test-cfg 全量编译（数十分钟级）在同事跑批期间不具性价比，已跳过并在此声明

## 五、收尾状态

1. ~~`ttl_bridge.rs`（7346aaca）待补标~~ → **已补标**（2026-09-18 晚，同事 WIP 零交叠区，编译门绿）
2. viewcodes 与 docs/plans 内如需逐处回溯，可参考重写后替身（第一节证据 4 的映射法：叙事关键词 `git log --all --grep` 反查）
3. ~~治理记录建议~~ → **已落地**：docs/GOVERNANCE.md 新增 §十二「工程史节点：2026-08 历史重写」，§十一标题死引用同步标记，永久生效四条工程约定
4. 重写操作人与批准记录仍不可考（发生在 08-20~08-23，无 commit/审批痕迹）——史实缺口保留，待有本地旧克隆者补证

> 报告人：值班会话（2026-09-18）。取证原始记录见 plan41.1-night-watch.md 18:5x 小节。
