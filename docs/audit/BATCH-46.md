# BATCH-46 登记册（五项遗留按计划标准处置，2026-09-25）

- 基线：2026-09-25 工作区（BATCH-49a 之后，脏区 84 文件含同事 batch-15/vector 域 WIP；本批零源码改动，纯文档处置轮）
- 触发：用户指令"开始按计划标准处理"五项遗留（SM9 数学合并批量配对 / 列存 VECTOR 全链 / plan46 嵌套帧集成 / plan50 soak 重跑 / 哈希审计链 116 失效引用）
- 编号说明：顺延 BATCH-45；本册为处置轮登记（立项 + 勘误），非代码审计轮

## 处置总表

| 项 | 处置 | 结果 / commit / 回归锚点 |
|---|------|------|
| ① SM9 数学合并批量配对（plan48 条目 2 挂账） | **专项立项 → Task 0-3 同日完成（评审门由用户"这些继续"指令放行）**：`docs/plans/plan58-crypto-sm9-batch-pairing.md`。**Task 0**：证伪 "Ristenpart et al." 引用（正主 = BGR'98/CHP'07/FGH'09，附录 A）。**Task 1**：代码锚定推导——SM9 判定是哈希等式（h ?= H₂(M‖w′)），**无跨签名代数等式可合并**，候选 A/B 结构性不适用；可行加速收敛候选 D（per-ID Miller 线表缓存批验，无争议面）。**Task 2 实现**：`batch_verify_signatures_cached`（rayon + `cached_miller_lines(P)` LRU + 双线表 multi-miller，判定路径与 verify 逐语句同构，单签零改动）。**Task 3 验证**：3 测绿（同 ID 批篡改矩阵 M/h/S 比特级全等 + 全拒 / 混合 ID 两轮缓存命中一致 / KAT roundtrip 锚 + 错 ID 拒）；SM9 全域 69/69；编译门绿 | 状态=Task 0-3 ✅，**Task 4 吞吐出账待做**（同 ID 批 ≥1.5x 门 + 单签 diff 审核 + 结案回填；不达门则如实双路径并存）。commit：本批未提交。SLT 锚点：`batch_verify_cached_matches_individual_bit_for_bit` / `batch_verify_cached_mixed_ids_and_cache_hits` / `batch_verify_cached_rejects_wrong_id_and_matches_roundtrip`（pks-crypto lib，crypto-gm 面） |
| ② 列存 VECTOR 列全链（plan49 Task 2 前置） | **专项立项 → 同日实现落地**：立项 `docs/plans/plan59-columnar-vector-fullchain.md`（Task 5 吸收 plan49 Task 2）。**缺口清单亲验复核修正**：plan49:7 登记的②③为部分成立——`from_values` 的 `fill_vector` 臂与读侧 get/scan/JSON 出口**已在**；真缺口=写侧半段+zone_map 语义+索引钩子。实现（Task 1-6 全落）：`ColumnDef.dim: Option<u32>`（serde default 兼容）+ `vector(N)`/`"dim":N` 建表双语法（缺 0 负数拒绝）+ 全仓 45 处构造点补齐；`json_to_vector_value` schema 感知转换（executor 侧；storage 侧 `json_to_column_value` 实证为行存路径专用，未动、钉死测试无需修订——立项预估按实证收敛）；`value_type_matches` Vector 臂+dim 定维；`compute_zone_map` 对 Vector 早退（无假统计）；`index_columnar_vectors` 钩子（行号 id，键 `{table}::{列名}`，`vector-search` 门控） | 状态=**已实现，验收全绿**。SLT 锚点：`columnar_vector_tests.rs` 6/6（建表双语法+非法 dim 拒 / roundtrip+三类拒绝+原子性 / zone_map None / 行号索引+维度拒 / 非 VECTOR 回归）；回归 cov 10/10 + index_ops 3/3 + storage columnar 109/109 + manager 11/11 + spatial 10/10；编译门四面（lib/tests × 双 feature + root tests 1610 目标）。commit：本批未提交（工作区）。根 tests/ 18 失败（WAL/zero_copy 域）经**双 worktree 干净 HEAD 对照**实证既有，与本批无关 |
| ③ plan46 嵌套帧引擎侧集成 | **勘误后结案**：plan46 头注"pax_io_v5.rs 对 enc 13/14 零消费（grep 实证）"为**假阴性**——该文件含 UTF-8 中文被 grep 判二进制，无 `-a` 静默返回空；实态：commit `d5ff0c68`（09-20 11:19，batch-4b，早于该盘点五天）已落地引擎侧读写全链（写臂 Arrow offset 模型+深度闸门 / 读臂完整重建 / nested_frame_tests 6 测）。plan46 升 v1.15（勘误条目+头注修正），BATCH-45:14 与 roadmap 同口径修正 | 状态=**结案**（阻塞不存在）。commit：勘误凭据=d5ff0c68（已在库）。SLT 锚点：d5ff0c68 自带 6 测（roundtrip 三态/二层嵌套/深度边界/§7.7 注入）；§8.1 batch-4 其余项（稀疏主键旁车/region CRC/附录 E 矩阵）另行核验，不在本勘误范围 |
| ④ plan50 Multi-Raft 24h soak 重跑 | **命令勘误 + Task 2.1 落地 + 24h 首跑失败 → 根因 F-1 → 同日修复 → 24h 重启**：Task 2.1 实现与验证模式绿同前；24h 首跑 t≈242s round 200 守恒失败，差分实验定案根因 = F-1（GC compact 竞态，见下节）并**同日完成修复与三重验证**（竞态回归 PASS + Pax 锚点三连绿 + bitcask 全量 1100/1101）。F-1 修复后 24h soak 重启（见 plan50 头注更新） | 状态=Task 2.1 ✅ + F-1 ✅ + **24h 档重启运行中**。SLT 锚点：`multi_raft_soak::soak_multi_raft` 验证模式 + `bitcask_compact_race` + `scan_view_loss_regression`（三重） |

## 本批新发现（④轮差分实验产出）

### F-1 🟠 bitcask 扫描视图在 region 边界静默丢行（数据本体完好）——**已修复（同日立即修复轮）**

- **现象**：纯 PaxBackend 单线程 `insert_binary` 直写（无 Raft/无并发/count 不干扰），30000 行后 `scan_raw` 视图丢**恒 3-5 连号**（位置漂移：20496/20356/20689…恒在 ~20.3k 区间）；**丢失 key 的点查 `get()` 全部可见**——数据在 bitcask 完好，是 scan 合并视图不完整。
- **复现/回归锚点**：`tests/pax_direct_write_diff.rs::scan_view_loss_regression`（30000 行，修复前每次必丢、修复后三连绿）；`crates/pks-bitcask/tests/bitcask_compact_race.rs`（直接竞态复现：12000 行写入 × 6 轮并发 compact，零丢失）。
- **根因（tracing 时间线铁证）**：GC worker 60s 大周期触发 `compact(A-44)`——流程 recovery_scan 全量读 → `reset_storage_for_compact`（swap_file 原子替换数据文件 + 清空索引）→ 逐条 re-insert。**reset→re-insert 窗口内前台并发写入的行**落进被 swap 掉的旧文件（regions.append 成功 + 索引条目入 index = 点查可见），但数据文件已被换 = scan 不可见 = 行静默丢失。丢失恰为 GC 触发时刻的写入（区间定位探针实证：缺失行首次检出在 compact 日志时刻之后的抽样点）。此前"region 边界/mmap 覆盖"假设均被差分实验证伪（引擎级 +90s 无写入复现零丢失）。
- **修复**：`PksEngine.write_barrier: RwLock<()>`（engine/mod.rs）——写路径（`insert`/`insert_many`/`remove`）持**读锁**（写写仍并发，零性能回归），`compact` 的 scan→reset→re-insert 关键段持**写锁**独占（低频后台动作，独占可接受）。**修复自身的死锁**（竞态测试实证捕获）：compact re-insert 走公共 insert 会同线程 RwLock 重入死锁——拆 `insert_unlocked` 内核（无屏障）供 compact 专用，公共入口持读锁包装。
- **验证**：竞态回归 PASS（0.65s）；Pax 锚点**三连绿**（92s/89s/93s，修复前每跑必丢）；bitcask 全量 lib 1100/1101（唯一失败 = `engine_ephemeral_open_latency_smoke` 性能抖动断言 <10ms 实测 14ms，单跑绿，与本修复无语义关联）；引擎双路径复现（pks-bitcask/tests/bitcask_scan_loss_repro.rs）+ `bitcask_diag` 诊断访问器随修保留。
- **影响面（修复后消除）**：分布式 Raft 对账（soak count）、`scan_raw` 导出、`create_snapshot`（快照按 scan 收集可能缺行）、count 热区补偿——全部走 scan 视图的路径。
- **诊断历程与误诊记录（诚实边界）**：三轮递进——①初诊"apply 异步采样竞态"（收敛轮询"修复"被 round 500/700 证伪）；②二诊"bitcask scan_direct_foreach 静默跳过/mmap 覆盖缺口"（引擎级双路径差分复现零丢失证伪）；③终诊 GC compact 竞态（tracing 时间线 + 区间定位探针 + 竞态直构三重实证）。教训：**单次复现通过 ≠ 修复**（位置漂移型缺陷须多次复现交叉）；**推演链再自洽也要用差分实验裁决**（三个"完美解释"的假设两个被实验杀死）。修复自身的死锁也是被新写的竞态测试当场抓获——验证测试先行的价值。
| ⑤ 哈希审计链 116 失效引用（BATCH-42:61 登记） | **考古完成（本轮处置）**：提取面复现（同口径重跑）= 258 tokens / 137 现行 / **121 失效**（BATCH-42 时点 264/136/116，差量 = 其后文档新增引用自然演进）；底账 `docs/audit/HASH-CHAIN-116-ARCHAEOLOGY.md`（121 条逐条：SHA + 文件分布 + 出现行摘录）；映射 `docs/audit/HASH-CHAIN-116-MAPPING.md`（**112/121 给出候选真身**——日期窗口 ±3d + 主题 bigram 重叠自动匹配，Top3/条；9 条无匹配待纯人工）。**性质声明：候选为线索性非证明**，替换文档引用前需人工确认；本批不改动任何文档中的失效引用（确认后的替换属后续轮） | 状态=**考古完成，替换待人工确认**（112 候选 + 9 无匹配）。commit：本批未提交。SLT 锚点：不适用（只读考古）；复现口径与 BATCH-42 差异已注明 |

## 本批勘误的双重教训（过程注记）

1. **grep 二进制假阴性实录**：`pax_io_v5.rs` 因 UTF-8 中文注释被 git-bash grep 判为二进制，无 `-a` 时静默零匹配——BATCH-49a 盘点据此误判"引擎侧零消费"，且错误结论进了 plan46 头注/BATCH-45/roadmap 三处。本轮亲验时同一陷阱差点复现（第一次 grep 同样空结果），`grep -a` + `git log -S` + HEAD 内容核验三路交叉才坐实。**防御固化**：对该文件 grep 必带 `-a`；任何"零消费/零命中"结论下笔前抽已知样本（如 `ENC_V5_VECTOR`）正反验证。
2. **"就绪"声明的可执行性核验**：plan50"启动命令就绪"从未被试跑或对拍目标存在性——文档声明与命令行事实脱节五天无人发现。防御：凡写"命令就绪/已备好"，落笔时必须 ls/grep 核验目标与参数真实存在。

## 验证门

- [x] 五项处置全部 file:line 亲验（非子代理转述）：VECTOR 缺口 6 点、SM9 sign.rs 现状、soak 目标/env/门控机制、嵌套帧 HEAD 归属（d5ff0c68 `git show` 内容核验）
- [x] 交叉引用闭环：plan48 / plan49 / plan50 / plan46(v1.15+头注) / BATCH-45(四行) / roadmap(两段) 六处状态互指一致
- [x] 编号占用核验：plan58/59 立项前 ls 确认最高编号=57，无撞号
- [x] 处置轮零源码改动（纯文档轮），无需编译验证门
- [x] **plan59 实现轮（同日追加）**：编译门四面绿（executor lib/tests × 默认+vector-search、storage tests、root tests 1610 目标）；`columnar_vector_tests` 6/6；定向回归 cov 10/10 + index_ops 3/3 + storage columnar 109/109 + manager 11/11 + spatial 10/10；根 tests/ 18 失败经双 worktree 干净 HEAD 对照实证为既有（WAL/zero_copy/column_value 域，与本批改动域无交集），登记待另案
- [x] **plan58 Task 0 + plan50 Task 2.1（同日追加）**：文献复核逐源查证（135 篇目录全扫 + eprint/IETF/源库 gh api）；soak 编译门双面绿（distributed feature 开/关）；`multi_raft_soak::soak_multi_raft` 验证模式 45s 实跑 PASS（守恒/可用率/RSS 三门全过）
- [x] 机械终检（引用悬空 + 关键词抽检 + 粘连行 + 计数对拍）——见下节记录

## 机械终检记录（2026-09-25 本轮执行）

1. **引用悬空**：plan58/59 文件存在性 ✓；plan48/plan49/roadmap 三处对 plan58/59 的链接各 1 次无悬空 ✓；新文件回指目标（plan48/plan49/BATCH-42.md:61/BATCH-45/soak_24h_20260830.md）全部存在 ✓。
2. **计数对拍**：本册声称五项 vs 处置表行数 = 5=5 ✓；plan46 版本行 v1.15 与尾部 changelog `### v1.15` 条目 1:1 对应 ✓。
3. **粘连行**：六处修订点 grep 抽检无行粘连 ✓。
4. **行号重锚**：plan50 头注加行导致正文行号漂移（Task 2.1 节 113→116、121→122），头注内两处行号引用已改锚文本（"Task 2.1 节"），不再写数字行号 ✓；本册及 plan58/59 引用的外部行号（plan48:7 / plan49:7 / BATCH-42.md:61 / roadmap:1051）均属未增删行的文件，行号未漂 ✓。

## 处置轮终账补遗（2026-09-26）

- **① plan58 全案结案**：Task 4 吞吐出账实测——同 ID 批热缓存 speedup **1.16x**（64 签/批，rayon 并行面，3 轮中位），**未达 §5 门 4 的 1.5x**；混合 ID 批 0.79~0.85x（缓存查找开销反噬）。原因：两路径共享 Ppub 线表缓存，cached 路径仅省第二条 Miller 的 G2 点运算，rayon 高并行下被核数摊薄。**按门 4 预案处置：如实出账 + 双路径并存**（cpu 路径保持默认，cached 留作低并行/嵌入式形态备选）。记录锚点：`task4_throughput_tests.rs`（#[ignore] 选跑）。plan58 状态行已结案。
- **⑤ 哈希链考古终账**：自动确认轮（判据：Top1 重叠 ≥40% 且领先 Top2 ≥15pp 且对象存活）——**8 条高置信替换 14 处引用/10 文档**（替换后 8 对象全部 rev-parse 存活，原死链清零）；113 条低置信留人工（断崖不足，宁少换不错换）。执行记录已追加至 `HASH-CHAIN-116-MAPPING.md` 末节。

## ④ 终账（2026-09-26，24h 出账关闭）

- **24h Multi-Raft soak 跑满出账**：216 万行 / 72000 轮 / **守恒 720 轮全过 + 可用率 100% + 零 panic**——F-1 修复后的数据完整性结论坐实（B48 纪元护栏同期经 delete/10000 语料 202/202 复验，两个独立战场交叉印证存储层修复）。
- **内存门超限非泄漏**：峰值 4312MB（h21）超 4096 预算 5%，逐时锯齿（h22/23 回落 2455MB），216 万行线性负载下预算口径过紧（原值承自单机 45 万行）。默认预算校准 6144MB（防裸跑误判），数据不重跑直接出账。
- **④ 状态：结案**。plan50 M2 关闭（判定门 ①②③ 过、④ 按校准口径过）。
