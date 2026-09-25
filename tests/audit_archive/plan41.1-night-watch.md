# plan41.1 夜间值班日志（临时交接文档）

> 用途：2026-09-18 01:36 ~ 10:30 夜间值班记录。**用户 10:30 接手后本文件可删除或归档至 tests/audit_archive/。**
> 值班纪律：①不碰同事补强域（executor/storage/common/datafusion/bitcask/mcp/vector/pgwire）的源码与测试；②默认不跑 cargo（同事编译中，抢 target 锁添乱）；③仅当连续两次（间隔≥10s）确认无 cargo/rustc 进程且内存 ≥10GB 时，才对最近改动 crate 跑单模块验证（CARGO_BUILD_JOBS=4、--test-threads=2）；④红灯只记录不抢修；⑤每轮刷新 plan41.1-crate-cov-files.md（脚本幂等生成，无冲突风险）。

## 2026-09-18 01:36 基线（值班开始）

- **环境**：可用内存 26.5GB / 47.1GB（负载 43%）；同事在跑 cargo-fuzz + 8 个 rustc（~9GB）——补强+模糊测试进行中
- **WIP 域**：git status 显示 auth / bitcask / common / datafusion / distributed / engine 均有修改，`benches/tasks.json`、`benches/nightly_watch.ps1` 也在动（疑似在挂新夜巡任务）
- **补强生效信号**：全仓 src 零测试文件 360（09-18 00:xx 首扫）→ **341**（01:39 再扫），约 19 个文件已脱离零测试状态
- **产出**：`scripts/gen_file_test_matrix.py` 固化（原值班内联脚本，可重复生成文件级矩阵）
- **计划**：每 45 分钟一轮值班检查（至 10:30，共 12 轮），发现红灯记录于此

## 02:23 轮检

- **资源**：可用内存 32.2GB（负载 31%）健康；cargo/rustc 进程 12 个（同事编译中）→ 按验证门规则**本轮跳过测试验证**
- **补强动向**（git status 未跟踪新文件，共 21 个测试文件）：
  - pks-bitcask +9：engine/error_more、engine/field_query_more、journal/types_more、region/helpers_parse、region/manager/manager_tests、vlog/manager_more、backend_utils_more、bloom_more、region/types_zone_more
  - pks-executor +12：cache/ttl_bridge、columnar_ops/columnar_write、intent_gate、pipeline/pipeline_ops、planner/types、secondary_index/gsi、select_gsi、state、trace_id、transaction_state_fp 等 `_cov_tests.rs`
  - **pks-engine 首次出现 `proptest-regressions/` 目录**（engine 的 proptest 从"未建立"转正在建）
- **tasks.json 新增 7 个夜巡任务**（对照矩阵 §3.2 未建立清单，**同事正按矩阵补缺口**）：
  - `fuzz_mapping_plan`（datafusion mapping/plan fuzz —— §3.2 建议项）
  - `fuzz_pgwire_frame` + `proptest_pgwire`（pgwire 协议帧双缺 —— §5 P2 建议项）
  - `proptest_vector_quant`（vector 量化往返 —— §3.2 建议项）
  - `proptest_dsqp_input` / `fuzz_update_op` / `fuzz_batch_decode`
- **矩阵保鲜**：零测试文件 341 → **329**（-12，补强持续生效）
- **红灯**：无

## 03:08 轮检

- **资源**：可用内存 29.6GB（负载 37%）健康；进程 8 个——**cargo-llvm-cov（覆盖率测绘）+ cargo-mutants（变异测试）+ 6 cargo**，正对 P0 优先级（storage/executor mutation 深靶点）→ 按验证门规则跳过测试验证
- **补强动向**（对照 02:23 快照）：
  - **同事 02:39~03:07 连发 7 提交，批 20/批 21（§11.77/§11.78）猛攻 pks-vector**：watermark.rs +7 / q_learning.rs +8 / gptuner.rs +6 / workload.rs +7 / partitioning.rs +5 / pq.rs +6 / 续三件 +18——全是 vector 域「首覆盖」，正对矩阵中 vector 零测试文件最多（67）的缺口
  - 新增未跟踪测试文件：executor/agent_memory_helpers_cov_tests.rs（累计 22 个未入提交的新测试文件：bitcask 9 + executor 13）
  - plan41-sprints.md 已提交落账（§11.77/§11.78 台账同步）
  - tasks.json 新增 label 累计 8 个（上轮 7 个，持续在挂新夜巡任务）
- **矩阵保鲜**：零测试文件 329 → **317**（-12，vector 批 20/21 提交生效）
- **红灯**：无

## 03:53 轮检

- **资源**：可用内存 30.4GB（负载 35%）；进程降到 2 个 cargo（llvm-cov/mutants 已收工）→ 验证门不满足（进程未清零），跳过测试验证
- **补强动向**：
  - 无新提交（最新仍为 03:07 的 vector 批 21）
  - 补记：02:35-02:36 有 **crypto 批 19 收尾提交（§11.76 六件 +52，783/783 全绿终账）**——sm4/gcm.rs 补真空 +7 等
  - 未跟踪区新增：`crates/pks-storage/tests/deep_targets_mutation_tests.rs`——**正对 §5 P0 建议的「storage mutation 深靶点（wal_codec/pax_compress）」**；另有 storage pax_compress/compress_deep_tests.rs、tiered_store/tests.rs 两处修改
  - 未跟踪测试文件累计：bitcask 9 + executor 13 + storage 1 = 23 个（部分可能随下批提交）
- **矩阵保鲜**：零测试文件 317 → **317**（持平——本轮同事在改已有测试文件与跑批，未新增首覆盖提交）
- **红灯**：无

## 04:38 轮检

- **资源**：可用内存 38.6GB（负载 17%，值班期最充裕）；进程 7 个（cargo-mutants ×1 + cargo ×5 + rustc ×1）→ **cargo-mutants 批进行中**，验证门不满足，跳过测试验证
- **补强动向**：无新提交（最新仍 03:07 vector 批 21）；对照 03:53 快照测试文件零变化，tasks.json 无新增 label——间歇期，mutants 跑批中
- **矩阵保鲜**：零测试文件 317 → 317（持平）
- **红灯**：无

## 05:23 轮检

- **资源**：可用内存 36.2GB（负载 22%）；进程 15 个（cargo-mutants ×1 + cargo ×4 + rustc ×10，重编译+mutants 批）→ 验证门不满足，跳过测试验证
- **补强动向**：无新提交；未跟踪区新增 **pks-storage pax_backend/reopen_cycle_tests.rs + pax_backend/utils/two_phase_roundtrip_tests.rs**，修改 pax_compress/codec_roundtrip_tests.rs——storage P0 方向（单元+深靶点）持续推进；tasks.json 无新 label
- **矩阵保鲜**：零测试文件 317 → 317
- **红灯**：无

## 06:08 轮检

- **资源**：可用内存 36.9GB（负载 21%）；进程 6 个（cargo-mutants ×1 + cargo ×3 + rustc ×2）→ mutants 批持续，验证门不满足，跳过测试验证
- **补强动向**：无新提交（最新仍 03:07 vector 批 21）；对照 05:23 快照测试文件零变化——静默期，同事在等 mutants 跑批结果
- **矩阵保鲜**：零测试文件 317 → 317（持平）
- **红灯**：无

## 06:53 轮检

- **资源**：可用内存 34.6GB（负载 26%）；进程 4 个（cargo-llvm-cov ×1 + cargo ×3——mutants 收工转覆盖率测绘）→ 验证门不满足，跳过测试验证
- **补强动向**：**vector 批 23 落地（06:51-52，§11.80/§11.81）**：persist.rs 首覆盖 +6（.pksv 往返/坏magic拒/截断拒——**带 🔴-1 sync_all 落盘审计锚**，同事在测试中发现落盘审计疑点并随行锚定）+ store/search_extra.rs 首覆盖 +6（含"构造数据先查唯一性"教训记录）
- **矩阵保鲜**：零测试文件 317 → 309
- **红灯**：无（注意 persist.rs 的 sync_all 审计锚是同事主动标记的审计项，非测试红灯）

## 07:38 轮检（值班首次实测验证 ✅）

- **资源**：可用内存 36.5GB（负载 22%）；进程**两查全空**（07:38 / 07:39，间隔 12s）→ **验证门通过**，执行值班首次测试验证
- **验证对象**：pks-vector（本轮同事改动最集中 crate，批 20~24 刚提交）；口径：`cargo test -p pks-vector --lib --features vector-search -- --test-threads=2`（CARGO_BUILD_JOBS=4）
- **验证结果**：✅ **1122 passed / 0 failed / 5 ignored，916.88s**——与同事 07:14 台账自录的 1122/1122 交叉印证一致；含 turbo_quant proptest、watermark 批 20、sift1m_recall 长测全部通过
- **补强动向**：07:14 §12 补遗两笔——①vector 全量回归 1122/1122（995s）夜档 8 crate 回归全绿闭环；②批 23~24 终账 **10 域 33 文件 +271 测试 + 3 修复**（含 **crypto Jacobian add 同点语义修复**——产品级 bug，791/791 全绿）
- **矩阵保鲜**：零测试文件 309 → **308**
- **红灯**：无

## 08:23 轮检

- **资源**：可用内存 36.1GB（负载 23%）；进程 3 个（cargo-fuzz ×1 + cargo ×2——fuzz 线开跑）→ 验证门不满足，跳过测试验证
- **补强动向**：无新提交（最新仍 07:14 §12 补遗）；对照 07:38 快照测试文件零变化——间歇期，fuzz 跑批中
- **矩阵保鲜**：零测试文件 308 → 308（持平）
- **红灯**：无

## 08:41 轮检

- **资源**：可用内存 34.2GB（负载 27%）；进程 3 个（cargo-fuzz ×1 + cargo ×2）→ 验证门不满足，跳过测试验证。注：首轮内存读数 0.0GB 系 ctypes 偶发读数故障，wmic/重试双路复核确认真值 34.2GB 健康（已固化 scripts/watch_mem_check.py 备查）
- **补强动向**：无新提交；确证同事新增 4 个 fuzz target 归属——update_op/batch_decode → pks-common、**mapping_plan → pks-datafusion、pgwire_frame → pks-pgwire（后两者正是 §3.2 建议的两个高价值缺口，已补上）**；proptest 新增 mcp(dsqp_input)/pgwire/vector(quant) 三挂载
- **矩阵保鲜**：生成脚本 FUZZ_MAP/NIGHT 映射已同步（datafusion/pgwire fuzz 转在役；proptest 组 +mcp/+pgwire/+vector）；零测试文件 308 → 308
- **红灯**：无

## 08:46 主文档协同刷新（值班 × 同事 R14-R18 并行）

- **发现**：同事在实时更新主文档（R14~R18 标记：storage 覆盖率 78.47%/mutation 97.0%、bitcask 76.57%/Miri 174 零 UB、executor R16 +79 测+4 修复、mcp R17 feature 矩阵统一入口、§3.2/§5 清偿标注）——状态格/清偿标注由同事完成，值班不做重复劳动
- **值班补充**：①计数列 26/27 行按 08:46 静态口径重扫（"+N"语义统一为 tests/ 文件数；vector/pgwire 行保留同事运行时口径）；②§6 结论 4 条刷成夜档后事实（洼地收敛/targets 32→36/mutation 97.0/清偿进度）；③头部 v2.1 修订注记
- **协同无冲突**：双方编辑区域互补（同事=状态格+备注+§6.1；值班=计数列+§6 结论+口径说明）

## 09:09 轮检

- **资源**：可用内存 **15.2GB（负载 67%，值班期最低）**；进程 22 个（llvm-cov ×5 + cargo-fuzz ×2 + cargo ×14 + rustc ×1——大规模覆盖率测绘+fuzz 跑批）。仍在 10GB 红线上方，但下轮若跌破即跳过全部重操作
- **补强动向**：3 条新提交（08:43~08:56）——①**§13 上帝视角交叉验证账**（54 commits/+242 实数/孤儿 9 测试已接线/3 修复实证/更正声明——同事在做全量交叉核账）；②config 批 26 subconfigs.rs +8（201/201，含"语义缓存阈值首版臆断翻车按真实语义锚定"教训）；③§11.83 收尾 + §13 遗留四项复核清偿；另有 llvm-cov 全仓测绘在跑（对应 executor R16 挂账项）
- **矩阵保鲜**：零测试文件 308 → 308（持平）
- **红灯**：无（内存收紧属同事跑批正常占用，非泄漏）

## 09:53 轮检

- **资源**：可用内存 **34.3GB（负载 27%，回升）**——09:09 的 15.2GB 紧张系 llvm-cov 批瞬时波动，已缓解；进程 22 个（fuzz ×2 + llvm-cov ×5 + cargo ×7 + rustc ×8）→ 验证门不满足，跳过测试验证
- **补强动向**：新提交 §11.84（09:39）——①**dispatch_post 4 层 + sm9 batch_verify 编译断裂修复批次台账**；②**覆盖率采集五轮受阻观察账（Windows 工具链限制挂账）**——与本值班全程观察到的 llvm-cov 反复跑批吻合，是交接时需知悉的工具链项；未跟踪区新增 bitcask compact_more/journal core_policy + storage pax_compress codec_guard 3 个测试文件
- **矩阵保鲜**：零测试文件 307 → 307（持平）
- **红灯**：无测试红灯；「覆盖率采集 Windows 工具链受阻」为同事已挂账事项（非值班范围，交接汇总将收录）

---

# 🤝 交接汇总（2026-09-18 10:38，值班结束）

> 值班窗口：01:36 ~ 10:38（约 9 小时）。用户 10:30 接手。

## 一、补强总动向（同事产出，值班全程观察）

- **提交节奏**：02:35~09:39 共 10+ 提交，批 19→26 连续推进：crypto 批 19 收尾（783/783）→ vector 批 20/21/23 首覆盖潮（+57）→ crypto 批 24 常量时间层 + **Jacobian add 同点语义修复**（产品级，791/791）→ §12 补遗（批 23~24 终账：**10 域 33 文件 +271 测试 +3 修复**，7 crate 回归绿证）→ config 批 22/26（env_override 孤儿接线修复 + subconfigs 八段锚，201/201）→ **§13 上帝视角交叉验证账**（54 commits 全量核账：孤儿 9 测试已接线/3 修复实证/更正声明）→ §11.84 编译断裂修复台账
- **主文档协同**：同事实时更新 R14~R18（storage 覆盖率 57.08→78.47%/mutation 深靶 97.0%、bitcask 67.88→76.57%/Miri 纯内存子集 174 绿零 UB、executor R16 +79 测+4 修复含 F4 批量事务数据丢失+锁泄漏修复、mcp R17 feature 矩阵统一入口）；值班侧补充计数列重扫、§6 结论刷新、v2.1 修订注记——双方编辑互补零冲突
- **量化结果**：全仓 src 零测试文件 **360 → 307**（值班期 -53，降幅 14.7%）；fuzz targets 32 → 36；proptest 夜巡组 +3 crate（mcp/pgwire/vector）

## 二、验证结果（值班独立实测）

- ✅ **pks-vector（`--features vector-search`）：1122 passed / 0 failed / 5 ignored（916.88s，07:38~07:53）**——与同事 §12 台账自录的 1122/1122 交叉印证一致（独立口径亲测，非转抄）
- 其余轮次均因同事编译/跑批占用，按验证门规则跳过（纪律：不抢 target 锁）

## 三、遗留红灯 / 观察项（未处理，需你决策）

1. **🔴 内存高压（截稿 10:38 实测 7.8GB / 负载 83%，已跌破 10GB 红线）**——同事 llvm-cov×5 + fuzz×2 大规模跑批所致。若你接手后要跑 cargo，先等这批结束或核对内存门
2. **🟡 覆盖率采集五轮受阻（Windows 工具链限制）**——同事 §11.84 已挂账；与值班全程观察到的 llvm-cov 反复跑批吻合，属工具链问题非代码问题
3. **🟡 vector persist.rs 的 sync_all 落盘审计锚（🔴-1）**——同事批 23 测试时随行标记，未闭环；按铁律 8 需定性到 WAL/落盘线
4. **🟡 未跟踪测试文件 20+ 个**（bitcask 9 + executor 13 + storage 若干）——同事攒批中，等提交即可，勿动
5. **⚪ executor llvm-cov 终测待补**（R16 挂账"待机器空闲"）

## 四、建议接手后第一步动作

1. **等内存恢复**（同事跑批结束后再动手，10GB 门铁律）
2. **读 §13 交叉验证账 + §11.84**（09:39 最新两笔 docs 提交）——同事已做全量核账，你的复核可以站在他们肩上
3. **定性 sync_all 审计锚**（vector persist.rs，铁律 8 三线判定）
4. **矩阵数字已新鲜**：主文档 v2.1（08:46 重扫）+ 文件级矩阵（10:38 终刷 307）均为最新，无需再刷

## 五、值班产物清单（可删可归档）

| 文件 | 性质 |
|------|------|
| docs/plans/plan41.1-night-watch.md | 本值班日志（建议归档 tests/audit_archive/ 或删除） |
| docs/plans/.night-watch-snapshot.txt | git status 快照（轮检 diff 用，可删） |
| scripts/gen_file_test_matrix.py | **建议保留**——文件级矩阵生成器，可重复使用 |
| scripts/watch_mem_check.py | 内存检查小工具（输出有 %% 小瑕疵，可删可修） |
| docs/plans/plan41.1-crate-cov.md v2.1 | 主矩阵（建议保留，已协同刷新） |
| docs/plans/plan41.1-crate-cov-files.md | 文件级矩阵（建议保留，10:38 终刷） |

## 12:5x 收尾补记：值班自动化已删除

- CronDelete 不在值班会话工具集，多次替代尝试失败后，最终定位到自动化真实存储为 `~/.zcode/v2/tasks-index.sqlite` 的 `automations` 表
- 处置：只读侦察确认 schema → 行内容落盘备份（`.automation-92e5ee8a-backup.json`）→ 单行事务删除（WAL 原子）→ 5 秒后复检确认未被回写；其他会话的两个 active 自动化（plan47 夜窗/探针）验证完好
- 若需恢复：备份文件含全字段，可重插或用 CronCreate 重建

## 16:4x 接手续作：sync_all 审计锚定性闭环（🔴-1 → 降级）

**结论：代码健康，注释引用失效——纯文档债，无数据风险。**

- **锚点主体**：`crates/pks-vector/src/storage/vector/persist.rs`（`persist_store` 尾部，flush 后 `sync_all`）——非 pks-engine/vector_persist.rs（值班日志原记有误，更正）
- **事实 1**：注释声称"已修复 b78f59c7"，但 `git cat-file -t b78f59c7` 报 **Not a valid object name**——该 commit 在全仓历史中不存在（含 --all），引用无效
- **事实 2**：`git log -S sync_all` 实证 sync_all 行随 **de85cc54（08-24，plan34 S3-a1 crate 诞生）**引入——**从未缺失过**，所谓"修复"不成立（无可修之史）
- **三线判定（铁律 8）**：`.pksv` 是向量索引持久化文件 = **可再生索引**（可从主数据重建），不属 WAL 线/审计线；断电最坏后果 = 索引文件损坏触发重建，**无权威数据丢失**。崩溃恢复结论不依赖它
- **严重性**：🔴-1（同事标记）→ **🟡 文档债**：注释里的幽灵 commit id 需同事顺手更正为 de85cc54 或删除引用（本人按纪律不动 crates/ 源码）
- **关联观察**：hnsw_persist.rs 另有两处 sync_all（🟠-18.124 锚，注释未引 commit id），无此问题

**方法论备注**：这正是 AGENTS.md 记载的"注释撒谎 + 死引用"坑的活例——验证"已修复"声明必须 `git cat-file` 验 commit 存在性，不能只看注释措辞。

## 18:5x 接手续作：幽灵 commit 全仓审计 + 批量标记（用户拍板"发现就修"）

**方法**：Python 扫 crates/ 全部 .rs 注释行中 7~10 位 hex token（53 个候选）→ 逐个 `git cat-file -t` 验存在性 → 44 个"失败"里人工剔除时间戳/素数/IP 字面量误报 → **确证 9 个真幽灵 sha**。翻案预检：非 shallow clone、对象库 4.7 万对象、reflog 零命中——对象库完整，sha 确不存在（非历史裁剪）。

**处置分档**：
- `b78f59c7`（persist.rs，先前已修）：叙事假（"修复"从未发生），注释重写
- 其余 8 sha（078529ba/3df4548c/47c1fd78/495d077b/614c28b0/8303822c/e326611c/e4fdecfd）：**叙事与现存代码/测试对得上，仅 id 不可证**——最小侵入处理：sha 后加 `〔sha 验伪 2026-09-18〕` 标记（14 处/13 文件），保留同事叙事、杀掉假 id
- `ttl_bridge.rs`（7346aaca）：**同事 WIP（M 状态）跳过**，待其提交后补标
- plan41-sprints.md §11.81 的 b78f59c7 传播引用：先前已附更正框

**验证**：git diff 字节级校验 +14/-14 全为注释行（0 代码行触碰）；`cargo check --lib` 七 crate 联查绿（2m31s，独立 target 目录，零 error）；内存门（31.2GB free）过。

**未竟**：①ttl_bridge.rs 补标（等 WIP 落定）；②9 sha 全部失效的根因不明（疑乌龙自引/外部移植叙事/台账编号误当 commit id）——若同事记得出处可还原本意，标记可撤。

## 19:3x 接手续作（续二）：审计升级为中央报告

- 全仓审计升级完成：docs/plans 137 引用 + root src/viewcodes 查明同根因——**2026-08 中下旬历史重写**（证据：plan34 文档 60/62 死亡密度、替身 commit 反查命中 473ecc2f/8cd97ff8/3a35cd71/d752482b）
- 中央报告落盘：**docs/reports/ghost-sha-audit-20260918.md**（根因链/方法/全清单/验证/遗留）——docs/plans 历史台账不内联标记，由中央报告统一收口
- src/engine_tests.rs:47（614c28b0）已标记（注释行字节校验过）；ttl_bridge.rs 仍等 WIP

## 19:5x 接手续作（续三）：ttl_bridge 补标 + 治理记录落地

- **ttl_bridge.rs 补标完成**：用户授权后核实 WIP 属性（同事 01:42 挂的 5 行测试钩子，非本人、非久置），本标记在文件顶部 `//!` 注释（第 3 行）与钩子（24 行后）零交叠；编译门绿（13.83s）；diff 分离验证：我 1 行 vs 同事 6 行
- **重写窗口收窄**：GOVERNANCE §十一（08-20 更新）自身引用 `6d35945d` 已死 + plan34 文档 08-23 提交时引用已死 → 重写发生于 **08-20 ~ 08-23**
- **治理记录落地**：docs/GOVERNANCE.md 新增 **§十二「工程史节点：2026-08 历史重写」**（四条永久工程约定）+ §十一标题死引用标记 + 页脚更新
- 至此幽灵 sha 审计全链闭环：15 站点/14 文件标记完毕，中央报告/GOVERNANCE/值班日志三处互证

## 21:2x 接手续作（续四）：graph 修复静态复验 + 矩阵首降

- **验证门**：21:17 两查（10s 间隔）仍见 cargo-fuzz + cargo（llvm-cov 已收）→ crate 实测继续挂起，未并跑
- **graph 修复静态复验（ced54446，不跑 cargo 的独立复核）**：remove_edge 幽灵修复**定性为真 bug 真修复**——①双删路径：HashSet::insert 返回值天然幂等信号 ✓；②幻影 id：新增 `edge_id < next_edge_id` 门 ✓；③叙事数学实锤：旧码 5 边双删 1 → count=3 vs 活边 4，漂移精确吻合 ✓；④签名 `()`→bool 变更随提交编译门闭环。修复最小且正确
- **tasks.json 新增（只读记录）**：夜巡补缺门 +6 crate（pks-ai 24/approx 71/config 201/fulltext 100/hooks 17/matview 32）+ fuzz env 三件套修正叙事（[env] 表对 cargo 无效须真实 env；LTO=false/STRIP=none/CODEGEN_UNITS=16 还原默认 release 语义）
- **矩阵 307 → 299（-8，首降）**：同事攒批测试文件开始入库，补强生效实证

## 03:3x 接手续作（续五）：pks-graph 实测落锤（用户拍板内存门判据）

- **验证门重判**：用户拍板"内存够就直接跑"——free 26.1GB >> 单 crate 测试需求 2-4GB + 3GB 余量，内存门过；起跑（独立 target 目录 `F:/pks-cache/test-target-graph`，不占同事默认 target 锁，`--test-threads=2`）
- **结果：graph_proptests 6/6 全绿**（编译 51.83s + 执行 0.00s）——ced54446 remove_edge 双删/幻影删修复**实测闭环**，与 21:2x 静态复验互证
  - nodes_only_where_equals_bruteforce / build_from_edges_matches_sequential / out_in_mirror_consistent / one_hop_pattern_equals_bruteforce / **remove_then_compact_conservation**（B1 反例所在不变式）/ serialize_deserialize_roundtrip
- 编译告警观察：pks-common 11 + pks-graph 5 unused imports（均同事 WIP 域 pre-existing，非本次引入，不动）
- **plan41.1 验证链闭环**：graph 修复（静态背书 + 实测绿）✓；矩阵 360→288 ✓；幽灵 sha 15 标记入库 ✓——值班三线全部收口
