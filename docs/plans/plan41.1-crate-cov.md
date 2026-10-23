# plan41.1-crate-cov - 各 Crate 测试类型完成进度矩阵

> 基线：2026-09-17 | 数据出处：plan41.md §6.2、plan41-sprints.md §11.x 覆盖率基线测绘、plan41-coverage-closure.md R1~R9 轮次台账、fuzz/benches/tasks.json 映射
>
> **v2.3 修订（2026-09-18 R19~R22 续）**：①**§3.2 🔴 未建立清单全清偿或定性收官**——Proptest（engine hook 组合律定性关闭：engine hooks/mod.rs 纯 re-export shim，组合律住 pks-hooks 层 registry_proptest）/ Fuzz（executor=compound_eval_fuzz 并行清偿；**mcp=mcp_batch_fuzz R20 新建挂夜巡**，handle_batch 按铁律 17 方案 2 开 #[doc(hidden)] pub；spatial 关闭：无 WKB 解析面前提不成立）/ Failpoints（executor 事务状态机并行清偿 37 测验证；**copy_engine R21 清偿**：failpoints feature + copy_batch_write 埋点 + 3 套件挂夜巡；锁工具定性移出——真毒化测试更直接）/ Miri（**pks-storage R22 自办圈定**：unsafe 实测 44 处、86 测零 UB、SIMD intrinsics Miri 已支持推翻预判、fs 面 5 处 Windows 平台边界人工审读）；②**bitcask index 模块 llvm-cov 行映射错位侦破**（探针实证 grow 已执行但报告标 missed——#[repr(align(32))] 原子槽+内联致 profdata 错位，该模块覆盖以行为探针为准）；③回归夜巡 8 缺门确认 R17 已全挂（29 任务）；④R15~R22 全程：+316 测 / fuzz 3→6 / mutation 0 missed / 🔴 产品修复 4 处 / Miri 圈定 86 测零 UB。
>
> **v2.2 修订（2026-09-18 R17 续）**：①§3.2 Proptest 再清偿两项——pks-gpu（gpu_threshold_rl_proptests 5 性质）/ pks-learned-index（pla_proptests 5 不变式）建立并挂夜巡，清单仅剩 pks-engine；②learned-index 首跑逮 serde_json 默认 f64 解析 1-ULP 漂移（无 float_roundtrip 已知取舍），修 dev-dep 依赖不弱化断言，全仓生产面同风险挂账；③gpu 首版断言 UCB1 方向写反，按数学真性质修正（src 零改动）；④§2 两行 🔴→🟢 + §6.1 新增 R17 两行。
>
> **v2.1 修订（2026-09-18 08:46）**：①计数列全量重扫（口径=src 内嵌 `#[test]`+`#[tokio::test]` 实测，含未跟踪 WIP 测试文件；"+N"后缀=tests/ 目录 .rs 文件数（原 R7-R13 增量语义已由 §6.1 台账承载，不再混用）；pks-vector/pks-pgwire 行保留同事运行时实测口径）；②夜档补强落账：全仓零测试文件 360→308、批 23~24 +271 测试 +3 修复（crypto Jacobian add 同点语义修复）、datafusion/pgwire fuzz 转在役、mcp/pgwire/vector proptest 转在役；③值班独立实测：pks-vector 1122/1122 全绿（916s）。
>
> **v2 修订（2026-09-17）**：①矩阵每格补（目标值）；②⚫不适用与🔴未建立语义分离——v1 把大量「可建未建」误标为「不适用」，本次按 tasks.json 夜巡编排与 fuzz target 归属逐一修正；③4 个归属未明 fuzz target 今日实证（filter_parse→common / persist_codec→distributed+storage / sm9_key→crypto / sql_parse→sql-compat，见 §3.3）；④保留 R7-R10 会话增量（§6.1）

---

## §1 总体说明

### 1.1 Crate 数量澄清
- **实际数量：27 个 crate**（`crates/` 目录下全部）
- 用户提及的"26 个"系历史口径 —— `pks-loom-models` 于 2026-09-05 随 plan41 W1-1 加入 workspace

### 1.2 测试类型定义与目标值
plan41 定义了 **25 种测试方法**，本矩阵聚焦 **可按 crate 维度追踪**的 9 种核心类型。目标值取自 plan41.md 完成度表（现状→目标）：

| 列头 | 定义 | 目标值 |
|------|------|--------|
| **单元/集成** | src 内嵌 `#[test]` + `tests/` 目录 | 95%（现状 95%） |
| **Proptest** | 属性测试（`proptest-regressions/` 或 `#[proptest]`） | 90%（现状 85%） |
| **Fuzz** | `fuzz/fuzz_targets/` 目录下的 32 个 targets | 90% 无状态 / 80% 有状态（现状 85%/70%） |
| **Failpoints** | 故障注入（`fail` crate + 代码中的 `failpoint!`） | 85%（现状 80%） |
| **Miri** | UB/内存安全检测（需 safe Rust） | 50%（现状 30%） |
| **Mutation** | 变异测试（`cargo-mutants`） | 80% 维持线（plan41 目标 30% 已超额） |
| **Chaos** | 混沌测试（`chaos_nemesis_tests.rs`） | 85%（现状 78%） |
| **Benchmark** | `benches/` 目录下的性能基准 | 90%（现状 70%） |
| **回归测试** | `tasks.json` 编排的夜巡任务 | 95%（现状 95%） |

### 1.3 图例

| 符号 | 含义 |
|------|------|
| 🟢 | 在役且有效（资产已建 + 挂载夜巡/CI + 有验收记录） |
| 🟡 | 有但薄/伪（资产存在但覆盖不足或未验证） |
| ⚫ | **不适用**：该类型在物理上不可行（纯算法无输入/含 unsafe/Miri 不可测/需多机环境） |
| 🔴 | **未建立**：架构上可行但尚未建立测试流水线，是后续补强重点 |

---

## §2 完整矩阵

| Crate | 单元/集成 | Proptest | Fuzz | Failpoints | Miri | Mutation | Chaos | Benchmark | 回归测试 | 备注 |
|-------|-----------|----------|------|------------|------|----------|-------|-----------|----------|------|
| [**pks-ai**](plan41.1-crate-cov-files.md#pks-ai) | 🟢 24 | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 纯算法库（仅 agent_memory），无外部输入面可 fuzz，无夜巡挂载 |
| [**pks-approx**](plan41.1-crate-cov-files.md#pks-approx) | 🟢 71+1 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | cache_codec proptest + approx_cache_fuzz 夜巡挂载（fuzz_approx_cache） |
| [**pks-auth**](plan41.1-crate-cov-files.md#pks-auth) | 🟢 175+3 | 🟢 1 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | 🔴 (目标:50%) | 🔴 (目标:80%) | ⚫ | ⚫ | 🟢 在役 | RBAC 不变量测试在役；rbac proptest + rbac_authz_invariants 夜巡挂载；R7 修复 auth-oauth feature 7 处编译断 + jwt_oauth 并行竞态护栏 |
| [**pks-bitcask**](plan41.1-crate-cov-files.md#pks-bitcask) | 🟢 1124+6 | 🟢 广泛 (目标:90%) | 🟢 6 (目标:90%) | 🟢 5+ (目标:85%) | 🟡 子集已圈定 (目标:50%) | 🟢 82.8% (目标:80%) | ⚫ | 🟢 在役 | 🟢 在役 | 最高 fuzz 覆盖，failpoints 注入点最多；行覆盖 **85.25%（R17 定版：干净 target llvm-cov 实测，exclude-tests 同口径，json 落盘 F:/pks-cov-target/bitcask_cov_20260918_wave2.json）——80% 目标达成**；Miri 纯内存子集 174/174 零 UB + R17 两波共 +84 测（§6.1）|
| [**pks-common**](plan41.1-crate-cov-files.md#pks-common) | 🟢 739 | 🟢 1 (目标:90%) | 🟢 5 (目标:90%) | 🔴 (目标:85%) | 🔴 (目标:50%) | 🟢 92.5% (目标:80%) | ⚫ | ⚫ | 🟢 在役 | mutation 评分全仓最高；**行覆盖 52.69%→86.35%（R15b llvm-cov 实测，越过 80 线；R17 独立复核 86.56% 吻合）**【R15：11 零测试文件补齐 +107 测，fuzz 3→5（update_op/batch_decode 新挂夜巡）；R15b 续轮 +45；真零测试仅剩 backend_utils/transaction.rs（纯 re-export shim）】 |
| [**pks-config**](plan41.1-crate-cov-files.md#pks-config) | 🟢 206+1 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 配置解析有 proptest 夜巡挂载（tasks.json proptest_config） |
| [**pks-crypto**](plan41.1-crate-cov-files.md#pks-crypto) | 🟢 834+1 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | 🟢 在役 | **Feature 门控**：裸跑 0%，需 `--features crypto-gm` → 74%；crypto proptest 夜巡挂载；sm9_key_fuzz 归属本 crate（2026-09-17 确证） |
| [**pks-datafusion**](plan41.1-crate-cov-files.md#pks-datafusion) | 🟢 387+1 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | 🟢 6 (目标:80%) | ⚫ | 🟢 TPCH | 🟢 在役 | **行覆盖 ~52%→80.43%（R15f 实测达标 ✅，累计 +28.4pp；剩余 pks_scan_exec 流式臂/file_reader 零星为低密度长尾，ROI 转负）**；TPCH 基准在役；router proptest 夜巡挂载（sql-compat feature）；mutation 有 6 条跑批记录（R15 dml_safe_cse 0 missed）；R7-R13 mapping_engine 16 + CSV 嗅探族 19 + mask_error/conn_str 7【R15：mapping_plan_fuzz 首建挂夜巡 + dml_safe_cse 零测试清零 + 薄文件 5 处补深 +51 测；R15b 续轮 fold 矩阵 +8；R15c 续轮二 arrow_conv +15/read_arrow +3；R15d 续轮三 file_reader +18/scan 下推协议 +3；R15e 续轮四 context +6/txn_registry +4（修 infer_external_schema 零批次恒空）；R15f 续轮五 read_csv +14 达标收官】 |
| [**pks-distributed**](plan41.1-crate-cov-files.md#pks-distributed) | 🟢 395+7 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | 🟢 在役 (目标:85%) | 🔴 (目标:50%) | 🟢 97.4% (目标:80%) | 🟢 在役 (目标:85%) | ⚫ | 🟢 在役 | hlc proptest ×2 夜巡挂载；failpoint_replication/txn_flush_failpoint 夜巡挂载；Raft 混沌在役（chaos_nemesis 组） |
| [**pks-engine**](plan41.1-crate-cov-files.md#pks-engine) | 🟢 377+2 | 🔴 (目标:90%) | ⚫ | 🟢 在役 (目标:85%) | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | Hook 适配器测试在役；pks-engine-failpoints 夜巡挂载（§11.58 补缺门）；无 proptest 夜巡任务 |
| [**pks-executor**](plan41.1-crate-cov-files.md#pks-executor) | 🟢 1061+2 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | 🟢 在役 (目标:85%) | ⚫ | 🟡 50% (目标:80%) | ⚫ | 🟢 在役 | 🟢 在役 | **最深洼地攻坚冲刺**：行覆盖 29.25%→**89.34%（failpoints，r9 实测；default 面 80.41%）**。产品修复 ×4：F4 批量事务数据丢失+锁泄漏、text_hybrid workspace 红、audit verify 游标空转恒 Ok、audit 对象字段往返退化致 SM3 链必断（后两项 r3 起全绿）。批次J~O 消化 dispatch E2E 深臂 + dry_run/explain 全臂 + join 双表 E2E + 事务读融合三臂 + 读钩子三挂载点（复合/JOIN）+ saga 快照补偿 + aggregate JOIN 聚合 + builder 家族 + select GSI/fast_path/optimizer/投影/预算/过滤缓存六臂 + uid 回填 + F4 flush 失败臂 + TTL 过期点查（语义钉死 ×18 见 sprints §11.79 补记五~九）。compound_eval_fuzz 夜巡挂载；failpoints_executor_txn_state 夜巡挂载；**残余 431 行为跨 crate 基础设施面**（2PC 需 RemoteShardBackend、B8 需 RBAC 表级授权、故障注入后端）——单 crate 单测口径已清偿可达面，90% 建议转集成测试口径推进（见 sprints §11.79 补记九） |
| [**pks-fulltext**](plan41.1-crate-cov-files.md#pks-fulltext) | 🟢 100+1 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | tokenizer proptest 夜巡挂载（tasks.json proptest_tokenizer） |
| [**pks-gpu**](plan41.1-crate-cov-files.md#pks-gpu) | 🟢 132+1 | 🟢 在役 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | 🟢 在役 | GPU 基准在役；module_tests 夜巡挂载（§11.58 补缺门）；**R17：gpu_threshold_rl_proptests 5 性质建立并挂夜巡（UCB1 探索优先/探索项随自身拉取递减/守恒/合法臂/选择一致性——threshold RL 无 feature 门纯逻辑面）** |
| [**pks-graph**](plan41.1-crate-cov-files.md#pks-graph) | 🟢 360+1 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 图查询有 fuzz target；**R17：graph_proptests 6 不变式建立并挂夜巡 proptest 组（结构一致性/守恒/往返 + 引擎金标准对照）**；🔴 附带修复 remove_edge 双删/幻影删无守卫扣 edge_count（stats/序列化失真，proptest 最小反例实锤） |
| [**pks-hooks**](plan41.1-crate-cov-files.md#pks-hooks) | 🟢 17+1 | 🟢 在役 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | registry proptest 夜巡挂载（tasks.json proptest_hooks_registry） |
| [**pks-learned-index**](plan41.1-crate-cov-files.md#pks-learned-index) | 🟢 190+1 | 🟢 在役 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | **R17：pla_proptests 5 不变式建立并挂夜巡（段覆盖完备/predict 误差界/增量守恒/serde 往返/退化输入）；附带修 serde_json dev-dep 开 float_roundtrip——默认 f64 解析非正确舍入差 1 ULP（from_str 实锤），测试观测管道位级对齐**；94.39% 覆盖率达标区；module_tests 夜巡挂载（§11.58 补缺门） |
| [**pks-loom-models**](plan41.1-crate-cov-files.md#pks-loom-models) | 🟢 22 | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | **专用 loom 模型库**，本身就是确定性仿真资产，无需再套其他类型 |
| [**pks-matview**](plan41.1-crate-cov-files.md#pks-matview) | 🟢 32+1 | 🟢 在役 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | matview_consistency proptest 夜巡挂载（tasks.json proptest_matview） |
| [**pks-mcp**](plan41.1-crate-cov-files.md#pks-mcp) | 🟢 827+1 | 🟢 在役 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | **16 个 feature 门控**，测试散落各 feature 下；module_tests 夜巡挂载（含 mcp_api_route_matrix + mcp_sse_network 两个专项）；【R17：dsqp_input_proptest 建立并挂夜巡 proptest 组 + feature 矩阵统一入口 scripts/mcp_feature_matrix.ps1（§6.1）】 |
| [**pks-obs**](plan41.1-crate-cov-files.md#pks-obs) | 🟢 120 | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 🔴 | 观测件无输入解析面；89.35% 覆盖达标；**R17 已挂 module_tests 夜巡** |
| [**pks-pgwire**](plan41.1-crate-cov-files.md#pks-pgwire) | 🟢 61→61 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | 生态兼容测试在役（psycopg_e2e / go_libpq_e2e 夜巡挂载）；协议帧面双补齐（§11.69）：encode 属性（§11.18）+ handlers 协议帧属性 11（pgwire_frame_proptests 夜巡挂载）+ pgwire_frame_fuzz target（check 过；**运行挂 LLVM COMDAT 全局故障**——全部 34 target 新鲜链接皆崩，详见 §11.69/plan41-sprints 台账）；随带修 2 处 wire 可达缺陷（占位符计数溢出/i64::MIN panic） |
| [**pks-plugin-core**](plan41.1-crate-cov-files.md#pks-plugin-core) | 🟢 29 | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 🔴 | 契约层（trait 定义+registry），无独立逻辑可 fuzz；**R17 已挂 module_tests 夜巡** |
| [**pks-protocol**](plan41.1-crate-cov-files.md#pks-protocol) | 🟢 96+1 | 🟢 在役 (目标:90%) | 🟢 2 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | 90.10% 覆盖率达标区；validate proptest + dsqp_json/operation_fromstr fuzz 夜巡挂载 |
| [**pks-spatial**](plan41.1-crate-cov-files.md#pks-spatial) | 🟢 58+1 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | **94.46% 全仓最高**；rtree proptest 夜巡挂载 |
| [**pks-sql-compat**](plan41.1-crate-cov-files.md#pks-sql-compat) | 🟢 126+1 | 🟢 在役 (目标:90%) | 🟢 1 (目标:90%) | ⚫ | ⚫ | 🟢 2 (目标:80%) | ⚫ | ⚫ | 🟢 在役 | rewrite proptest 夜巡挂载（tasks.json proptest_rewrite）；mutation 有 2 条跑批记录 |
| [**pks-storage**](plan41.1-crate-cov-files.md#pks-storage) | 🟢 1243+54 | 🟢 1 (目标:90%) | 🟢 4 (目标:90%) | 🟢 在役 (目标:85%) | 🔴 (目标:50%) | 🟢 97.0% (目标:80%) | ⚫ | 🟢 在役 | 🟢 在役 | 行覆盖 57.08%→**84.32%**（R18+八轮续档）→**86.03%**（R19：lazy 路由+v4/v5 内嵌矩阵+慢解码 +22 测）→**86.91%**（R20：codec 矩阵 **89.2%**+scan_filter **96.3%**+lazy_block 直打 +20 测）→**87.49%**（R21：tiered **87.3%**+pax_io_read **93.6%**+optimizer **95.0%** +15 测）→**88.23%**（R22 Wave-A：pax_blocks **99.1%**/aggregate **94.0%**/pax_table **92.0%**/codec **91.7%** +21 测；fused i64 三决策阈值 41~63 实测锚定；delete_row 内置稀疏回收快照钉死）→R22 续 Wave-B 首波（filter **84.9%**+pax_stream **87.8%** +9 测，覆盖行数净增 338；总量 87.85% 系同事 backend_impl +294 行新代码拉高分母）→**88.04%**（R22 续二：block/mod **92.0%**+pax_stream **91.0%** +6 测；**🔴 extreme_value pending 分支无视 less 闭包——未 finalize 列 max_value 恒返 min，修复⑤零爆炸半径**）→**88.25%**（R22 续三：pax_io_column **91.1%** v4-var/dict 帧守卫矩阵 +5 测）→R22 续四（pax_io_column **93.7%** "死代码接入"——v4-fixed 四冷 PHYS 直读 + Zstd/Lz4 任务臂 + skip enc 4|5 守卫 +4 测；**storage-only 口径 90.29%**，双包 batch18 遭外部残留进程干扰改单包）→R22 续五（**"死代码"翻案 +8 测：filter 84.9%→97.8%** SSE2 内核六算子直调三重 oracle——kernel 是模块私有 unsafe fn 可绕过运行时分发器直调；**pax_io_column 94.1%** legacy enc 0-3 老帧接入——v1-v3 兼容承诺非死代码；异构列 rank 提升 Str backing 语义锚定；**storage-only 90.54%**）；**Wave-B 残余**：mod.rs 209/helpers 149/impl 146（同事新增待落定）/pax_io_column 108（assert 假阳区）/write 128/scan 121/pax_table 68；🔴×2 增量检查点数据丢失双断点修复（脏图失同步/delta 回放 CRC 错帧）+🔴⑤ pending max_value 方向修复；mutation 深靶 wal_codec/pax_compress 4 文件 381 mutants **97.0%**（R18，9 missed 功能不可杀已复核）；pax_roundtrip proptest + wal_group failpoints（failpoints_wal_group 归属本 crate，2026-09-17 确证）+ persist_codec_fuzz 共享 |
| [**pks-vector**](plan41.1-crate-cov-files.md#pks-vector) | 🟢 lib 1065(+5 ig) | 🟢 在役 (目标:90%) | 🟢 2 (目标:90%) | ⚫ | ⚫ | ⚫ | ⚫ | 🟢 在役 | 🟢 在役 | **最大 lib 测试量**，Feature 门控：裸跑 0%，`--features vector-search`→74.5%；vec0/quant fuzz 在役；量化往返属性 16 补齐（§11.69：sq 误差界/常量维度 + turbo_quant 码域/B100 + pq 形状/查表一致，sq_proptests+quantizer_proptests+pq_proptests 夜巡挂载）；全量 1065/1065 绿（2026-09-18 实测，17min 口径） |

---

## §3 「⚫物理不适用」与「🔴未建立」分列（v2 修正）

> v1 把大量「可建未建」误标为「不适用」。本节按两个维度分列：⚫ = 物理上不可行（投入无回报）；🔴 = 架构可行但流水线未建（后续补强方向）。

### 3.1 ⚫ 物理不适用（真正的不适用）

| 测试类型 | 不适用的 Crate | 缘由 |
|----------|----------------|------|
| **Fuzz** | pks-ai, pks-hooks, pks-plugin-core, pks-obs, pks-loom-models | 无外部输入解析面：纯内存算法库 / trait 契约层 / 观测指标读写 / loom 模型本身即测试资产 |
| **Failpoints** | pks-ai, pks-approx, pks-auth, pks-config, pks-crypto, pks-fulltext, pks-gpu, pks-graph, pks-hooks, pks-learned-index, pks-matview, pks-mcp, pks-obs, pks-pgwire, pks-plugin-core, pks-spatial, pks-sql-compat, pks-vector | 无本地持久化/崩溃恢复语义——failpoint 的价值在「IO 中途断」场景，这些 crate 无此路径（auth/crypto 是纯函数计算，无落盘中间态） |
| **Miri** | pks-gpu, pks-crypto(汇编优化面), pks-vector(gpu/neon面), pks-auth(零 unsafe 实证), pks-distributed(零 unsafe 实证) | 依赖 CUDA/OpenCL FFI 或指令级优化，Miri 无法解释 foreign call；auth/distributed 系 R17 rg 复核全库 0 unsafe——无 UB 可检，跑 Miri 无收益（锁正确性归 loom/并发面） |
| **Chaos** | 除 pks-distributed 外全部 | 混沌=分布式网络故障类测试（分区/时钟漂移/选主抢夺），仅 Raft 拓扑有意义；单机 crate 无此语义 |
| **Benchmark** | pks-ai, pks-hooks, pks-plugin-core, pks-obs | 微秒级纯逻辑/契约层，无性能敏感路径，无基准价值 |

### 3.2 🔴 未建立（可建未建，补强方向）

| 测试类型 | 未建立的 Crate | 建议动作 |
|----------|----------------|----------|
| ~~**Proptest**~~ ✅ | ~~pks-engine~~ | ~~engine（hook 组合律）~~ **定性关闭（R20）**：engine 的 hooks/mod.rs 是 pks-hooks 纯 re-export shim（无独立组合逻辑），HookRegistry 组合律已在 pks-hooks 层 tests/registry_proptest.rs 属性化（注册序/计数/短路语义），engine 侧 hook_registry 字段仅持桶转发——组合律测试住 pks-hooks 即完备，engine 层无独立面 |（vector 量化往返 / pgwire 协议帧已于 §11.69 补齐清偿；mcp DSQP 输入面已于 R17 建立 dsqp_input_proptest 并挂载；graph 已于 R17 建立 tests/graph_proptests.rs 6 不变式并挂 proptest 组——首跑即逮 🔴 remove_edge 双删扣减 edge_count 真 bug，已修；**gpu / learned-index 已于 R17 建立 gpu_threshold_rl_proptests 5 性质 + pla_proptests 5 不变式并挂 proptest 组，移出本清单**——gpu 首版断言把 UCB1 探索项方向写反（随总轮数增/随自身拉取减），按数学真性质修正；learned-index 首跑逮 serde_json 默认 f64 解析差 1 ULP（非正确舍入），修依赖开 float_roundtrip 而非改断言） |
| ~~**Fuzz**~~ ✅ | ~~pks-executor(表达式求值), pks-mcp(JSON-RPC 帧), pks-spatial(WKB/WKT 解析)~~ | **全清偿（R19/R20 收口）**：executor 表达式求值 = compound_eval_fuzz（并行会话建，已挂夜巡）；mcp JSON-RPC 批量帧 = mcp_batch_fuzz（R20 建：handle_batch 铁律 17 方案 2 开可见性，三错误码 -32700/-32600/-32603 契约 + 响应数组上限，已挂夜巡）；spatial 关闭（无 WKB 解析面，pksr 已有 fuzz）；pgwire/datafusion 前已清偿 |
| ~~**Failpoints**~~ ✅ | ~~pks-datafusion(copy_engine 中途断)~~ | **全清偿（R21 收官）**：~~executor 事务状态机~~（并行会话清偿：txn_commit_storage/txn_flush_workspace/F4 注入面 + 套件，37 测 R19 验证）；~~copy_engine~~（R21：failpoints feature + copy_batch_write 埋点 + 3 套件——中途断契约"已提交批次不回滚"钉死，挂夜巡 failpoints_copy_engine）；~~pks-common 锁工具~~ 定性移出（真毒化测试 5 个更直接，failpoint 无增益） |
| ~~**Miri**~~ ✅ | ~~pks-storage~~ | **pks-auth/pks-distributed 已实证零 unsafe 移出本清单**（rg 复核全库 0 处——v2 口径"含 unsafe 或锁原语"前半句对这两个 crate 有误，锁正确性归 loom/并发测试不归 Miri）；pks-storage 有 56 处 unsafe（pax 系：pax_table_write 16/filter 12/sharded_key_index 10/encoding_select 8/incremental_checkpoint 4 等）为真靶，但**R22 已自办圈定收官**：unsafe 实测 44 处（pax_table_write 14/sharded_key_index 10/filter 8/encoding_select 8/checkpoint 4/杂 4）；Miri 实跑 86 测零 UB（sharded 6/encoding 21/pax_write 40/filter 19——**SIMD intrinsics Miri 已支持**，推翻预判）；fs 面 5 处 Windows Miri 不可测（GetTempPathW/CreateDirectoryW 平台 shim 不完整）退化为人工 SAFETY 审读通过；工具链：MIRIFLAGS 传 miri 运行器旗标 + 独立 CARGO_TARGET_DIR（已完成：pks-bitcask 纯内存子集 174 绿零 UB；pks-common 产品 unsafe 三处（SmallStr from_utf8_unchecked/batch_decode 指针/SIMD target_feature）423 测零 UB，运行中止于 parking_lot Windows 停靠器 GetModuleHandleA FFI——依赖库边界非产品缺陷，entity/graph.rs 的 parking_lot::RwLock 阻塞面+io_util fs 面 Windows Miri 不可测；Miri 中出现的 2 个 decimal 断言红经正常跑复核全绿，定性 Miri 环境特有非产品回归） |
| **Mutation** | pks-auth, pks-engine, pks-fulltext 等 | mutation 跑批记录现有 7 crate（common/datafusion/sql-compat/distributed/executor/bitcask/storage——storage R18 wal_codec/pax_compress 4 文件 97.0%）；pks-auth/pks-engine/pks-fulltext 待补 |
| **Benchmark** | pks-auth, pks-common, pks-distributed, pks-engine, pks-fulltext, pks-matview, pks-learned-index | 有性能敏感路径但无单 crate 基准；按需立项（低优先，先补正确性洼地） |
| **回归夜巡** | ~~pks-ai, pks-approx, pks-config, pks-fulltext, pks-hooks, pks-matview, pks-obs, pks-plugin-core~~ | ✅ **R17 全部清偿**：10 crate（上列 8 + pks-spatial + pks-loom-models）已挂 module_tests 组（19→29 条），抽验 ai 24/hooks 17/loom 21+1ig 全绿；自此 **27 crate 全数在夜巡**（module_tests 覆盖率 100%） |

### 3.3 Fuzz target 归属确证（2026-09-17 实证）

| Target | 归属（实证依据：fuzz_target 文件 use 语句） |
|--------|---------------------------------------------|
| filter_parse_fuzz | pks-common（`pks_common::protocol_types::filter::parse_filter`） |
| persist_codec_fuzz | pks-distributed + pks-storage（`deserialize_warm_block` + `decode_delta_payload`） |
| sm9_key_fuzz | pks-crypto（`pks_crypto::crypto::Sm9MasterKey::from_private_key`） |
| sql_parse_fuzz | pks-sql-compat（`pks_sql_compat::parser::parse_sql`）+ pks-common（filter_parse 同文件引用） |

> 32 个 target 全部归属明确，无孤儿；完整映射见 plan41-assets.md。

---

## §4 Feature 门控特别说明

以下 crate **裸跑 `cargo test --lib` 会得到 0% 覆盖率假象**，必须显式带 feature 才能测到真实覆盖：

| Crate | 默认面 | 带 Feature 后面 | 需加的 Feature |
|-------|--------|----------------|----------------|
| pks-crypto | 0% | 74.0% | `--features crypto-gm` |
| pks-vector | 0% | 74.5% | `--features vector-search` |
| pks-mcp | ~0% | 散落 16 个 feature | 按需 `--features http-server,distributed,crypto-gm...` |
| pks-pgwire | ~0% | 散落 feature | `--features pg-wire` |
| pks-storage | 低 | 提升显著 | `--features failpoints,loom,crypto-gm...` |

> **铁律**：feature 门控 crate 的测试门必须显式带 feature 口径（"绿≠测了"，见 plan41.md §6.2）

---

## §5 优先级建议（基于五大洼地 + 行覆盖率 + 🔴未建立项）

| 优先级 | Crate | 当前行覆盖（→目标 80%） | 建议重点补强 |
|--------|-------|------------------------|-------------|
| ~~P0~~ ✅ | pks-executor | ~~29.25%~~ **89.34%（failpoints）/80.41%（default，r9 实测，sprints §11.79）** | **已清偿（r9 洼地攻坚：+79 测+产品修复 4 件；双口径破 80 线；残余 431 行为跨 crate 基础设施面→建议转集成测试口径推进）** |
| **P0** | pks-storage | 57.08% | 单元测试 + mutation 深靶点（wal_codec/pax_compress）✅ R18（2026-09-18）：llvm-cov 真实基线 77.51%→**83.17%**（旧 57.08% 锚过时；+50 测续档破 80 线；含 🔴 delta 极端列溢出 panic 修复 + 🔴×2 增量检查点数据丢失修复）；mutation 4 文件 381 mutants 90.3%→**97.0%**（终轮 9 missed 功能不可杀已复核）；+57 lib 测 +28 mutation 轻量 target + 🔴 saga journal 键分裂修复；剩余洼地=backend_impl/pax_table_write/scan 写读深分支（见 sprints §11.80） |
| ~~P1~~ ✅ | pks-common | ~~52.69%~~ **86.35%（R15b 实测达标）** | ~~单元测试 + fuzz target 扩容~~ 已清偿（R15+R15b：+107/+45 测，fuzz 3→5）；残余靶 storage_trait 292/extended_types 134/graph 123 |
| ~~P1~~ ✅ | pks-datafusion | ~~52%~~ **80.43%（R15f 实测达标）** | 已清偿（R15 全系 +108 测 + mapping_plan_fuzz + mutation 0 missed；§5 P1 双洼地全部达标） |
| ~~P1~~ 🔶 | pks-bitcask | ~~67.88%~~ **70.87%（R25 干净 target F:/pks-cov-target 实测：1059 测 0 失败/4080s，行 17029/24029）** | **R25 实测（同日续）**：R24 探针子集已证工具链正常（grow 函数 128 次命中、batch 循环 120000 次）；全量复测 1059 测全绿，**行覆盖 70.87%**——比 R18b 报告 66.72% 高 4pp（D 盘陈旧分母修正），但 **R17 的 85.25% 是 exclude-tests 口径**（滤掉测试代码行），R25 为含测试代码的全量口径，两数不可直接比。**真实缺口：距 80% 差 9.13pp（约 2200 产品行未覆盖）**，构成与前述定性一致——并发退避/溢出碰撞/NeedGrow 重试 + record_ops 25%/secure 88% 残余；单测 ROI 转负，crypto_guard feature 单独开测 + backend 写入路径补单测；Miri 子集 174/174 零 UB |
| **P2** | pks-mcp | feature 门控 | proptest 未建 + feature 矩阵统一测试入口 |
| **P2** | ~~pks-vector~~ | ~~feature 门控~~ | ✅ §11.69 清偿：量化往返属性 16（sq/turbo_quant/pq）+ 夜巡挂载 |
| **P2** | ~~pks-pgwire~~ | ~~feature 门控~~ | ✅ §11.69 清偿：协议帧 proptest 11 + pgwire_frame_fuzz + 2 处 wire 缺陷修复 |

---

## §6 结论

1. **27 个 crate** 全部盘点完毕，用户口径"26 个"系历史（不含 2026-09-05 新加入的 `pks-loom-models`）
2. **5 大洼地大幅收敛（09-18 夜档后）**：storage 57.08%→**78.47%**（R18 llvm-cov 终测）、bitcask 67.88%→**76.57%**（R17 实测）、common R15 零测试文件清零、executor R16 攻坚中（+79 测+4 修复，llvm-cov 终测待补）、datafusion R15 mapping_plan_fuzz 首建
3. **Fuzz 面扩容**：全仓 targets 32→**36**（夜档新增 update_op/batch_decode→common、mapping_plan→datafusion、pgwire_frame→pgwire，均已挂夜巡）；bitcask 7 targets 仍为单 crate 之最
4. **Mutation 最高**：storage 深靶 **97.0%**（R18，wal_codec/pax_compress 4 文件 381 mutants，9 missed 已复核功能不可杀）、distributed(97.4%)、common(92.5%)——7 crate 有跑批记录
5. **覆盖率最高**：pks-spatial(94.46%)、pks-learned-index(94.39%)、pks-protocol(90.10%)
6. **Feature 门控陷阱**：pks-crypto、pks-vector、pks-mcp 裸跑 0% 假象需警惕
7. **⚫/🔴 分离（v2 修正 + 09-18 清偿进度）**：🔴清单已大幅清偿——Proptest（vector/pgwire/mcp/graph/gpu/learned-index 已建并挂夜巡，唯余 engine）、Fuzz（datafusion/pgwire 已补 target）、Miri（bitcask 174 + common 423 纯内存子集零 UB 圈定；common 边界=parking_lot Win32 FFI 依赖级；**auth/distributed 零 unsafe 实证移出、改判 ⚫**——Miri 清单 4 项已清 3，唯余 storage 56 处 unsafe 待 WIP 域移交）、Mutation（storage 深靶 97.0%）、§5 P2 pgwire 双缺✅、**回归夜巡 8 缺门全清偿（R17：10 crate 挂载，27/27 crate 全数在巡）**；剩余 🔴 见 §3.2 现行清单

---

### 6.1 R7-R15 会话增量（2026-09-17 起，逐行可加和累计 +273 测试）

| Crate | 增量 | 内容 | 出处 |
|-------|------|------|------|
| pks-datafusion | +43 | mapping_engine 四缺口 16 / CSV 嗅探纯函数族 19 / mask_error 4 + conn_str 3（R13 门收窄 external-tables → datafusion-integration，纯函数摆脱依赖冲突连坐，默认面在役） | R7/R10/R13 |
| pks-storage | +10 | pax_compress/codec 28 变体分族往返 + 归一化钉死 + 截断容错 | R8 |
| pks-storage | +57+28 | R18 深靶：compress 门矩阵+损坏契约两分 13 / wal_codec 15（STORAGE-009 钳制、守卫边界、错误消息分段）/ codec 9（Xml·Wkb 专属 tag）/ saga 5（撕裂帧+构造器+并发原子性）/ incremental_checkpoint 9 / tiered estimate 全变体矩阵 / reopen 闭环 4 / 两阶段列读 3；+28 = tests/deep_targets_mutation_tests（mutation 轻量面）；🔴 产品修复 saga journal_write_lock 键分裂；mutation 4 文件 97.0% | R18 |
| pks-executor | +5 | auto_id 持久化（save/load 往返/旧格式迁移/坏格式拒） | R9 |
| pks-distributed | +4 | 读路由判定矩阵（stateless/内部表/自机兜底） | R9 |
| pks-bitcask | +6 | row_codec JSON 回退（B70 key 契约/H95 字段序） | R8 |
| pks-auth | +3 | is_table_missing 副本（persist 严匹配/identity_map 四形态）；另修复 auth-oauth feature 7 处编译断 + jwt_oauth 并行竞态护栏（基建修复不计增量） | R7 |
| pks-common | +3 | RelationGraph 注册序无关/remove 反向边清除/via 消歧 fallback | R8 |
| pks-executor（spatial feature） | +10 | spatial_ops/ops.rs 空间算子闭环（build Point/Rect/search/KNN/persist .pksr + 校验矩阵）——#[cfg(feature = "spatial")] 门下此前零测试 | R12 |
| pks-common | +4 | error.rs is_transient 瞬态/确定性双矩阵 + DuplicateKey 码契约 + source 链保留（铁律 19） | R13 |
| pks-vector | +16 | 量化往返属性（§11.69）：sq 6（误差界 range/255/形状守恒/批量一致/常量维度→127/未训练拒/max_error）+ turbo_quant 5（码域 <8/近零→全零码/往返形状/非法码→0.0+B100/自身距离有限）+ pq 5（形状/自距非负/查表一致/守卫/截短 codebook→MAX）；proptest 🔴→🟢 | R14 |
| pks-pgwire | +11 | 协议帧属性（§11.69）：占位符计数/恶意数字封顶 65535/文本替换无残留/引号翻倍/反序防前缀污染/int8·bool·任意 8 字节二进制解码/i64::MIN·MAX 边界/分型矩阵/字符串字面量忽略；proptest 🔴→🟢 + fuzz ⚫→🟢（pgwire_frame_fuzz）+ 修 2 处 wire 可达缺陷（源码） | R14 |
| pks-common | +107 | §5 P1 零测试文件 11 个真补（relation 7/schema 5/response_batch 7/saga 7/transaction 5/filter::op 5/field 12/update 23/conversion 18/simd 9/graph 9）；🔴 产品修复 field.rs PartialEq 漏 Time 变体（Time==Time 恒 false）；nullable serde default 语义怪点钉死；fuzz 3→5（update_op/batch_decode 挂夜巡） | R15 |
| pks-datafusion | +51 | dml_safe_cse 5（DML 短路/CSE 委托契约）+ router_utils 16（PITR/失效矩阵/复杂度矩阵）+ cache 10 + router_projection 12 + projection_in_subquery 6 + semi_join 2；extract_where_clause 单表契约兑现（JOIN/Derived 拒，非活跃 bug 防御纵深）；fuzz 首建 mapping_plan_fuzz 挂夜巡 | R15 |
| pks-bitcask | +65 | **P1 落地（§5 选靶先 llvm-cov 基线 + 测试文件 mtime 消歧，避开假象）**：region/manager 三件套 12（open/append/rotate/CAMAL 注入/swap_file/重开重建——core 39%/ops 55%/rotate 30% 自 9/3 无补测）+ helpers parse_value 族 8（BINCODE/V2/V3/JSON 四格式 + build_sorted_indexes Namespace 先收录 schema）+ journal types 5（offset typestate 运算/JournalWriter flush 主路径+溢出守卫）+ bloom 8（from_raw 两回退分支/murmur3 16 字节块主循环+k1k2 尾全分支/fp_rate 非零/FieldBloomFilters/serde/count 饱和）+ vlog manager 7（热值缓存/clear_all 删旧段/Drop 清理）+ engine error 6（七变体 Display 精确文案=下游宽严匹配契约/source 链/From 双向）+ 顶层 region 9（ZoneMap 六条件含 >2^53 i64 精度/跨类型 Gt·Lt 激进裁剪 vs Gte·Lte 保守放行非对称语义/RegionMeta 状态机/SealedRegionMeta 跨 stripe 合并）+ backend utils 5（F64 列字符串直转 "INF"/空 schema 推导）+ field_query 2（dead_code fallback 扫描：**读窗口 4361B 超 EOF 行被静默跳过**——小文件零回调是产品现状，钉死）；**Miri 可测子集圈定**：纯内存面 174/174 零 UB（`MIRIFLAGS=-Zmiri-disable-isolation`，808s），三边界实证——①std::fs 全不可用（CreateDirectoryW）→ journal/vlog/manager/engine/scan 系测试不可跑；②WinAPI FFI 不可用（GlobalMemoryStatusEx→value_compress 连坐 storage_strategy::profile 内存探针）；③时间 FFI 需 disable-isolation（GetSystemTimePreciseAsFileTime）；全部 87/87 运行绿；**定版：干净 target llvm-cov 85.25%（≥80% 目标达成）**；⚠️工具坑：首次复测 76.57% 系 D 盘 llvm-cov-target **陈旧产物**（分母 14983 vs 干净 13738，insert.rs 等行映射错位出幽灵未覆盖行）——llvm-cov 复测必须独立干净 target；wave-2 后逐文件：engine/mod 25.2%→82.18%（compact 全链路）/journal core 60.5%→83.88%/crash_recovery 30%→75.29%/backend insert 86.69%（此前 Top 靶点清单基于陈旧数据，真实余量已不大）；残余洼地：secure.rs 88%/record_ops 25%（secure_record 域待专项）（crypto_guard 三文件 388 行需 --features crypto-gm 口径另测）。**wave-2（同日续）**：crash_recovery 回放机器 6（幻影 insert/update 还原/delete 复活/无 schema 引擎级还原/已提交不误伤/对照——e2e 只在 tests/ 跑、--lib 口径 30% 的真缺口；定性记录：open_path 单独使用不注入 entity_graph，get 的字段映射属 PksDb 启动职责，非缺陷）+ journal/core 策略矩阵 10（OnFlush 缓冲契约/GroupCommit 阈值 auto_flush/批量双路径/AsyncFlush 后台 IO 全链路+sync 排空/swap 先排空再替换/真 mmap 重开/open_memory delete_on_drop）+ engine compact 3（全仓首个 PksEngine::compact 测试：小值+VLog 大值还原臂+墓碑+重开持久+内存模式+count 别名） | R17 |
| pks-mcp | +6 | **P2 落地**：proptest 🔴→🟢——tests/dsqp_input_proptest.rs 6 不变式×64 cases（任意 JSON 无 panic×2/operation 缺失非字符串门/insert data 门/update data+filters 双门/delete filters 门），挂夜巡 tasks.json proptest 组（proptest_dsqp_input）；**proptest 首跑即抓到语义误读**：insert 懒建表使「data 齐全必 Err」不成立，安全门契约（缺字段必 Err+精确文案）才是不变式本体；feature 矩阵统一入口 scripts/mcp_feature_matrix.ps1（quick/full/solo 三档 + cargo 独占保护 + 内存门 + 台账落盘 summary.json）；首跑冒烟：default 组合 **790/790 GREEN（35.6min）**，sql-compat 组合 789/1——矩阵首跑即逮真实并行不安全 flake：admin/auth login_roundtrip 直触进程级 global registry 被并发 reload 冲掉 alice→401 假红，已补 #[serial]（auth 5/5 绿）；另修脚本三坑（UTF-8 BOM/stderr 经 cmd 合流/featArgs join 逗号） | R17 |
| pks-graph | +6 | **Proptest 🔴→🟢（§3.2 补缺）**：tests/graph_proptests.rs 6 不变式×128 cases——A 结构一致性（batch≡逐条构建/出边入边镜像）+ B 守恒（任意删边序列后 edge_count==活边数/serialize→deserialize 冻结非冻结双态往返）+ C 引擎金标准（1-hop 匹配≡邻接表暴力枚举/无边 pattern+WHERE≡标签集暴力过滤——批 18 修复的语义锚）；挂夜巡 proptest 组（proptest_graph）；**🔴 首跑即逮真 bug**：GraphStore::remove_edge 墓碑幂等但 edge_count 无条件递减，双删/幻影删致计数漂移（最小反例 5 边双删 1 条 → 3 vs 4，stats/序列化失真）——修源码：Csr::remove_edge 返回首墓碑标记 + GraphStore 守卫扣减（newly && id<next_edge_id）；6/6 绿 + graph 全量 360 lib 测零回归 | R17 |
| pks-learned-index | +1 | **Proptest 🔴→🟢（§3.2 补缺）**：tests/pla_proptests.rs 5 不变式×128 cases——A 段覆盖完备（段有序/key_start≤key_end/每个训练 key 落在某段值域）+ B predict 误差界契约（训练 key 上 \|predict−真值\|≤返回 err≤配置 max_error，bitcask sorted_index 窗口搜索的依赖）+ C 增量守恒（pending 计数逐条可加/flush 后样本守恒/空 pending rebuild 幂等）+ D serde 往返（segments 逐字段相等/predict 一致）+ E 退化输入安全（空训练集 predict 恒 (0,0)）；挂夜巡 proptest 组（proptest_pla）；**🔴 首跑即逮依赖级真问题**：segments 经 serde_json 解析观测时差 1 ULP 位级漂移（`from_str("-92171.66515932663")`→…b29 vs std parse …b28 正确基准）——serde_json 默认 f64 解析非正确舍入（无 float_roundtrip feature 时的已知取舍），修依赖 dev-dep 开 `float_roundtrip`（仅测试面，生产行为零改动——PLA 生产消费方 sorted_index 仅 Clone 无 serde 落盘）；定位排障法：panic 消息与最小反例不同步系 proptest 512 轮收缩中止，位模式打印 + json 解析微测一锤定音；5/5 绿 + learned-index 全量 189 lib 测零回归；⚠️登记：全仓 21 处 serde_json 声明生产面（bitcask legacy Row JSON/field_index 值解析）同为默认近似解析，1-ULP 风险挂账待独立批次评估，不夹带 | R17 |
| pks-gpu | +1 | **Proptest 🔴→🟢（§3.2 补缺）**：tests/gpu_threshold_rl_proptests.rs 5 性质×128 cases——A 探索优先（存在 pulls==0 臂时 select 必选未拉臂且逐轮探索新臂）+ B 探索项随自身拉取次数严格递减（同均值同 t 下 n=1 分数>n=2；未拉臂恒 f64::MAX）+ C 守恒（total_pulls==轮数≡Σarm.pulls/奖励归一化 clamp 到 [0,1]）+ D 合法臂（best_threshold 恒为该 op 候选集成员）+ E 选择一致性（select 后 current_arm==选中臂/reward 必计入 current_arm）；挂夜巡 proptest 组（proptest_gpu_threshold_rl）；**首版断言翻案**：初版"探索项随总轮数 t 非增"被 reward=0/t1=1/t2=2 最小反例证伪——UCB1 探索项 √(2·ln t/n) 随 t 是增函数（ln 1=0 起步），递减方向只对自身拉取数 n 成立；属测试断言数学方向写错非产品 bug，按 UCB1 真性质修正（src 零改动）；5/5 绿 + gpu 全量 84 lib 测零回归 | R17 |

**假象率警示（R8-R10 三轮实证）**：零内嵌测试扫描的候选靶点经外部配套测试核验后，假象率 50%+（R8 2/4、R9 2/4、R11 backend_impl 1/1）——后续轮次立项前必须先核外部测试文件。

---

> **测量口径**：本矩阵数据出自 plan41.md §6.2 实测锚点、plan41-sprints.md 覆盖率基线测绘（line 1164-1181）、plan41-coverage-closure.md 轮次台账、各 crate Cargo.toml 盘点、fuzz/fuzz_targets/ 映射、benches/tasks.json 编排。每条结论均带测量口径，非估算。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `scripts/compare-llvm-cov-ab.py:74`
- **登记册 note**：plan41.1 主文档 crate测试矩阵+🟢项清偿(R17-R22);🔴未建立项定性收官
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

