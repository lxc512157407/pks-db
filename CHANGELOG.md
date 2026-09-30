# PKS-DB 更新日志

## Unreleased（2026-08-22 ~ 2026-09-06 · v0.9.2 之后 350 commits）

> 尚未发版（Cargo 版本仍为 0.9.2）。六条主线：plan34 workspace crate 拆分、
> plan37 DSQP v1.6 意图闸门 + F1-F46 协议一致性收口、plan39 DataFusion 55 升级与优化器刀法、
> plan40 插件挂载点、plan41 测试武器库全谱系盘点、plan42 testhub 测试平台；另有分布式/流式/权限收官专项。
> 提交明细：`git log v0.9.2..HEAD`

### 国际化：i18n 方案 A 全量迁移（2026-09-30，docs/i18n-design.md §4.3 S2 落地）

> 目标：源码英文原文模板 + zh_CN 翻译目录（编译期 include_str!）+ 错误码契约。
> 基建于 558e715f 立范（pks-common::i18n + msg() 形态 + 缺行回退英文）；本条目
> 汇总非测试错误点位 309 处（脚本正规提取，归一化后唯一模板 290）的分批迁移：

- **pks-storage 48 处**（16d6f7ff）：PAX lazy/idx/stream/v4/v5/FSST/安全列存全族
- **pks-crypto 64 处**（e8e8fd25）：SM2/SM4/SM9/CP-ABE 国密全族 + EC/KDF/RNG
- **pks-distributed 44 处 + pks-engine 30 处 + obs 16 + bitcask 17 + config 11
  + spatial 3 + protocol 1**（e824df9c）：grpc 转发/raft_log/2PC/分片边界/
  钩子拒绝/内网守卫/密钥文件/env 校验等
- **pks-executor + pks-auth**（本日收官提交）：admin/intent/audit 与 RBAC/RLS/
  SM9 认证族
- 附带修复：net_guard 括号结构（迁移脚本误伤后逐处人工复核）、根面
  AddrParseError 类型推断断点、{n:?} 占位符格式与 substitute 契约不一致
- 未含（登记为后续批次）：
  - **测试断言迁移**：A 类（耦合已迁移消息的断言）27 处已双语判据化
    （6397c340，locale 无关）；B 类 ~20 处（消息源码未迁移）留作未来
    源码迁移批的联动项；mcp_input_validation 17 处本就双语无需动；
  - **tracing 日志消息**：✅ 已完成（见下方独立条目，2026-09-30 五批
    提交 ~397 处；初测 443 为裸宏形态并入后的口径，实测存量少于此
    因部分点位已在错误面批次先行英文化）；
  - pks-common 11 处全在测试模块，源码迁移为 0；
  - entity_persist.rs（同事 WIP）点位跳过，待其入库后补；
  - attrs.rs 历史 NUL 字节缺陷已修（edb10d07 顺带，建议登记 BATCH）。
- 卫生守卫：catalog_hygiene_guard 常驻（70b22b9a）——占位符格式/集合
  一致性/重复键/坏行/空翻译五类漂移进不了主干（首跑抓 8 处真违规）。

### 国际化：tracing 日志结构化改造（2026-09-30，i18n-tracing-plan 第一+二步合并落地）

> 5 子代理并行批次，~397 处中文日志按三形态改造：数据拆字段进消息体
> 退化为 ≤8 词英文锚（字段名 ASCII snake_case，只搬运既有数据）。

- pks-distributed 145（22f05c64）：复制/选举/成员变更/快照/2PC/分片
  观测全族；reconciliation/setup/2PC 四处消息体数据拆具名字段；
- pks-vector 14 + pks-bitcask 13（a6862b89）：自学习组件/密钥文件/
  墓碑语义锚化；
- pks-engine 62 + pks-storage 18（c5d33203）：builder/审计持久化/
  WAL replay（replayed 字段）/分层存储；**此提交首版因目录级 git add
  误卷同事 alter.rs/sequence.rs WIP，soft reset 后以精确路径重做**——
  过程在 commit message 如实记录（与 e824df9c 同因的第二次教训）；
- pks-executor 31 + pks-auth 21 + pks-mcp 20（cc466482）：审计 GC/
  RBAC/SM9/HTTP 会话，维度校验与档位字段化；
- pks-datafusion 40 + pks-common 21 + 小 crate 12（d07959c0）：迁移
  调度/过滤器解析上限字段化/幂等缓存。
- 同事 WIP 域内残留 33 处已逐文件清点留档（router 18/entity_persist 7/
  ctor 4/state 3/dispatch_intent 1），待其入库后补。
- 验证：各批 cargo check 0 错 · distributed 341/341 · engine 143/143 ·
  bitcask 1097/1097 · auth 152/152 · mcp 796/796。storage/common 测试
  面当时的编译错为同事 EntityDef-indexes WIP 中间态（非本批回归，已提交
  树自洽已验证）。

### 安全/稳定性：code review 修复批（2026-09-29 第二~三批，台账勘误与真实落码）

> ⚠️ **台账勘误（codeview 2026-09-29 全仓复审发现）**：下方 2026-09-27 批中标注
> 的 **P0-D1 / P0-X2 / P1-D2 / P1-D3 / P1-D4 / P1-D1** 六项在当时的代码与提交中
> **均不存在**——修复被写进了本文档但从未落码（幽灵修复；`git log --all -S`
> 对声称符号全历史零命中可证）。已由 2026-09-29 批真实落码并验证，
> 本节替代原条目，原描述作废：

- **d4137c3b fix(raft)**：P0-D1 apply-after-commit 双侧落地（`RaftInner.pending_apply` 队列 + `last_applied` 水位，Leader/Follower 共用 `apply_pending_upto`，truncate/InstallSnapshot 同步清队列）+ P1-D1 persist 失败退位 + P1-D2 Phase-1 role 复核 + P1-D3 heartbeat 动态推进 commit + P1-D4 成员变更过半门与单在途约束。pks-distributed lib 341/341 ✓
- **62739881 fix(security)**：P0-X2 CTAS 物化前按源列裁列 + `with_column_security` builder + 挂载幽灵测试（3 测：别名绕过被堵/授权角色不误删/无策略不裁剪）。pks-datafusion(sql-compat) 542/542 ✓
- **6c91818b fix(security)**：P0-A via_principal 信任边界四层收窄（HTTP 单条/批量分流、call_dsqp 尊重已 scope 身份、rmcp_engine 身份注入）+ on_result 改写型 panic fail-closed。pks-mcp 796/796 ✓
- **0d53944f fix(audit)**：retention GC 三不变量（链首连续前缀/归档完整率 100%/head_hash 对齐实际删除位）
- **9092e3f6 fix(bitcask)**：region 删除失败墓碑改名（堵已压缩数据复活向量）

### 安全/稳定性：全仓 Code Review P0-P1 修复批（2026-09-27，docs/code-review-20260927.md）
- **P0-S1 bitcask compact 崩溃丢库**：compact 重构为「产物先行 + 原子换入」——存活载荷先写临时 journal → fsync → 原子 rename 换入 → 重建内存态，任意崩溃点旧数据完整（pks-bitcask engine/mod.rs；compact 10 测 ✓）
- **P0-D1 Raft apply-before-commit**：Leader apply 移到多数派 commit 达成之后；Follower 增内存日志镜像 `log_entries`，两侧均只 apply `(last_applied, commit_index]` 区间，任何节点永不 apply 未 commit 日志（pks-distributed --lib 337 测 ✓）
- **P0-X1 SM9 会话劫持**：会话复用前断言 principal.id 一致，不匹配强制重新 issue（含跨用户劫持回归测试）
- **P0-X2 CTAS/别名绕过列安全**：列安全按源列判定（输出列→源列映射），`SELECT salary AS x` 别名不再绕过；CTAS 物化前从逻辑计划抽取源列、无权限列在 BulkInsert 前丢弃（pks-auth 20 测 / pks-datafusion CTAS 3 测 / pks-executor 4 测 ✓）
- **P1 批（第二轮 5 项）**：Raft persist 失败 apply 前返回 Err、bitcask 删除改 offset CAS（并发写竞态重放收敛）、session id 熵退化修复（fill_random 失败兜底 splitmix64）、SM2 ECDH invalid-curve/无穷远点防御
- **P1 批（第四轮 4 项）**：rotate cleanup 改 offset re-check（scan→cleanup 窗口内并发新写不再被删，`remove_if_ptr` 条件删除原语）、Raft replicate_batch 加 Leader 身份复核（stale leader 拒写日志）、HTTP Bearer 兜底超管收窄（仅全局 Key 匹配/纯 dev 模式；只配 per-user Key 时 `Bearer garbage` 不再等于超管）、AuthZHook 内部表豁免从 `__` 前缀改封闭系统表名单（`__exfil` 仿冒表未认证写 fail-closed）
- **P1 批（第五轮 2 项）**：钩子 panic 隔离（P1-H2，`pks-hooks` HookRegistry 全挂载点 `catch_unwind`：可短路点 panic → fail-closed 拒绝/`is_leader`=false/改写型=true，观测点只跳过该钩子；新增 `hook_panic_count()` 留痕）；reopen 缺口（P1-S5）解除 3 个 `#[ignore]`——根因是测试 fixture 每次生成新临时路径（`tmp_base` 含 `as_nanos()`），非引擎缺陷，逐帧诊断确认 reopen 语义正确
- **P1 批（第六轮 1 项）**：读路径钩子收敛（P1-H1）——`on_query`/`before_scan` 从散落在 select_core 的 JOIN/单表两处上移到 `execute_dispatch` 单一咽喉点，按 `is_read_op` 名单覆盖 Select/Aggregate/Columnar/Vector/Graph/KG/Spatial 等 30 个读操作，此前完全绕过读钩子的 Aggregate、compound、PK 点查短路、Arrow 直通等路径全部过闸（Deny 防火墙不再 fail-open）；散落调用已删除，避免审计重复记账与限流双倍扣减
- **🆕 P0-S6 事务 rollback 静默失效**（第七轮新发现）：`PaxBackend` 的 `begin → 写 → rollback` 之后数据**完全不恢复**且不报错。根因是 P4.R1 重构后遗症——写侧快照用 V3 格式（字段名不内嵌），读侧 `do_rollback` 却用无 schema 的兼容版 `deserialize_row`（恒返回 None，`if let Some(row)` 静默跳过）。修：改用带实例级 entity_graph 的 `deserialize_row_with_graph`。新增 3 项回滚回归测试（纯 pax 键 / 热区键 / 删除恢复）
- **P1 批（第七轮 4 项 + tls 断链）**：
  - **P1-D3 LeaderOnly 写静默丢失**（真相比原判断更严重：`send_heartbeat` 从不推进 commit_index，叠加"只 apply 已 commit"后 LeaderOnly 写入返回 Ok 但永不 apply）：新增 `advance_commit_index_from_match`（按 match_index 中位数推进 + Figure-8 当期项检查）与 `apply_committed_local`，心跳末尾推进并 apply
  - **P1-D4 成员变更门禁**：`propose_membership_change` 加"一次只允许一个在途变更"约束 + `acked_count < majority()` 时不 apply config（原为无条件生效，并发变更可脑裂）
  - **P1-S4 双写通道一致性**：JSON 通道 `insert_with_txn` 在热区持有该 key 时同步回写热区（此前 binary 先写→JSON 后写会读到旧值，写入对读者不可见）。⚠️ 语义变更：热区不再无条件遮蔽 JSON 写入，既有 `r22_hot_tail_and_misc_arms` 断言已同步修订
  - **P1-X1 定性修正**：生产存储加密（`pks-bitcask::secure_record`）本就是 SM4-GCM(AAD)，报告原指控不成立；真正的问题是 `pks-storage` 的公开 `Encryptor` 通道里躺着一个非 AEAD 的 `Sm4CbcEncryptor` 且被 deprecated 注释推荐。新增 `Sm4GcmEncryptor`（AEAD，篡改密文/tag 必拒），`Sm4CbcEncryptor` 标记 deprecated
  - **tls feature 构建断链**（第四轮登记）：`pks-config` 的 `TlsSection` 补 `tls_min_version` 字段（默认 "1.3"）——`pks-mcp/http/server.rs:102` 引用了它但字段从未落地，`--features tls` 此前直接编译失败
- 修复明细与验证证据见报告 §9；遗留 P1 清单见报告 §9.3；**当前成熟度评级见报告 §10**

### 架构：workspace crate 拆分（plan34，S1-S6 收官 2026-08-25）
- **26 个成员 crate 落位**：四契约 crate 先行（pks-common 等）→ pks-config / pks-engine / pks-executor / pks-distributed / pks-sql-compat / pks-datafusion / pks-mcp 分批外迁；root 只剩 facade（保号：bins/benches/examples/跨域集成 tests 全留根，`pub use pks_x as x` 重导出下游零感知）
- **审计修复批**（8-26）：feature 转发 ×4 断链补齐 + CI failpoints/mcp-sdk 修复 + embedding 接线 + CDC 安全网补回
- **工程债清偿**（🟠-5）：lints 全员上收 + 陈旧路径门 + 38 双后缀收敛；lib/bins/benches/examples/tests 全绿

### 协议：DSQP v1.6 意图闸门全量落地（plan37，S0-S6 全绿 2026-08-27）
- **S1 闸门核心**：meta 意图容器（why/approval/confirm_token/note）+ 毁灭性操作三层闸门（标签匹配→影响预计算→审批）
- **S2** DC-1 物理删除 + 全量切闸；**S3** admin 双通道（admin_enabled + super_admin 双闸门，15 测）
- **S4 审计扩展**：分页 legacy 拒收（page/page_size 唯一口径）+ response_format 校验（json/arrow 载荷协商，payload_formats feature 门控）+ rows_affected 口径统一 + actuate notification 枚举
- **S5 IntentDefenseHook 防线**（6 测）+ 随修两处真实缺口：`__pks_intent_policy` 漏 SYSTEM_TABLES 白名单、Json 列 bitcask V3 往返退化读取兼容
- **S6** registry 申报收割 + dsqp.md response_format 落章；全量回归绿（17+17+6+5+35+6 测）

### 协议：spec↔实现一致性对拍收口（F1-F46，2026-08-27~28）
- **两批 e2e 对拍套件 37/37 全绿**（9+1 操作主链路/过滤运算符全集/类型自动转换/敏感掩码/group_by+having/saga/意图闸门挑战-响应等），修复 F1-F14 协议面断链
- **release-gate 批次**：数据面 34 过 + 治理面 29 过，修复 F15-F38 共 24 处源码断链（高严重性：F26 块级 bloom 不吸收原地更新值、F30 TOCTOU 复核缺失、F29 工单拒绝即烧单、F31 token 非毁灭旁路、F28 graph add_edge 抢路由）
- **追加收口**：F39-F45（SSE 真接线/订阅上限 50+释放/actuate 白名单 `PKS_ACTUATE_WHITELIST`/destructive 标记入闸门）+ F46（admin backup/restore 接线 + 连带修闸门旁路/meta 透传两个安全洞）；mcp_transaction/join/cov_r6 预存红修活（33/33、27/27、34/34）
- **终态门禁**：16 套件连跑 243 过/0 败/3 ignore；`cargo check --lib` 绿；命名门禁 847 文件 0 问题

### DSQP 协议硬化（F51-F59，spec 收口）
- **F51** rows_affected 升一等字段；**F52** dry_run errors 对齐 spec 形态
- **F53** D7 歧义字段自动推断（spec §3.3 收口，v1.6 矩阵清零）
- **F54-F56** 多表同名全返回 / trace_id 正规化 / 真网络冒烟
- **F57** 限流矩阵 + **F58** 分布式套件纳入部署面补验（TLS 偏差登记）
- **F59** 进程内 TLS 终止（spec §10.3.9 收口，新增 `tls` feature + rustls）

### 性能：DataFusion 54.1 → 55.0 与优化器刀法（plan39）
- **DF 55 全库升级**：TPC-H 22 查询全绿，正式口径 geomean 42.49ms 打平 DF54
- **S7 semi/anti join 小侧 build 纠正**：Q18 262→174ms，反超 DuckDB 地板
- **S5 zstd DCtx 复用**：SF=10 4904→1413ms（3.5x），反超 DataFusion 地板
- **churn 内存双修**：PAX tombstone 回收 + bitcask 热区水位（无界→有界）；另修 update/delete 未命中分支无条件 flush 的超线性根因
- **负结果纪律**：S8 filter pushdown 协议接线负结果落账（默认关）；S13 membership 动态过滤 Q17 -53% 判单点波动不可复现，保留为管道验证资产（默认关）
- **列级统计上报**：ChunkColumn::null_count（全 11 变体）+ PksScanExec Exact 上报，配套上游 IS NOT NULL 消除；急切逐块计数有 +15~25ms/查询规划税，改 opt-in（`PKS_NULL_STATS=1`）

### 大尺度验证
- **TPC-H SF=100 白天窗口 22/22 全绿** + **SF=300 三轮中位数基线落账**（21✓ 227.3s，Q21 已知✗）；夜间正确性门 TPCH_DIFF 值级对拍 + TPCH_MATERIALIZE_ONLY 开关（plan36）
- **修复**（plan36/29 域）：lazy 表 $eq 过滤器静默丢失（声明 Exact 从未执行）+ 日期列 Date32 化；冒烟夜双根因（aeris O(n³) 物化 7h + lazy 流 TLS 混流 18✗）
- **TPC-H SF=1000 物化**：lineitem 6 亿行 / 20.76GB / 2.46h，吞吐线性实证
- **24h 写读稳态浸泡**：全绿；实测每行常驻 ~4.2KB（写放大 52x），批大小参数化 + 分相延迟采样
- **churn 修复版浸泡 v7**：8.45h/25250 轮平台化实证（mem 300MB 稳态 / peak 443MB，对照修复前 ~2GB/h 漂涨），d 恒 1.5ms、对账零失手，三条判据满足；24h 口径止于人为误终止（详见 soak-churn-leak-fixes 报告 §4）
- **上游反哺 DataFusion**：PR #24821（IS NOT NULL 消除）与 Issue #24822（字典税）已发；membership 契约、IS NOT NULL 两份 issue 草稿落盘

### 测试武器库（plan41：20 项方法全谱系盘点，加权目标 76%）
- **变异测试四连跳**：0.0% → 21.3% → 45.4% → **78.9%**（663 mutants / 523 caught / 70min；顺手挖出第三例迁移失联：extract_expr_value 一元负号分支丢失 → PostGIS 负坐标 bug 复活 → 已修复 + 回归断言）
- **SQLancer 对打十二轮**（census3-12）：parse 16→0、PK NULL 8→0、EOF 160→0、CHECK OPTION 3→0；census fixture 回归 43/43 全绿，语句成功率 95%，census11 全程零崩溃 9113 行
- **porcupine 线性一致性真实现**：Wing-Gong 区间回溯 + 记忆化 + 失败子树剪枝，检测器自测 10/10 全绿挂夜巡
- **优化器计划 diff 基线库**：8 查询基线 + 快照 + PLAN_REBASELINE 重基线机制
- **有状态 fuzz 形态化**：bitcask_opseq_fuzz（字节驱动交错 + 镜像状态机，cov 1715 零违例）、pax_opseq_fuzz（双写路径 × BLOCK_SIZE 旋转 + P1-P6 守恒律，708runs / cov 1670 零违例）；fuzz target 全仓 27 个
- **蜕变测试万条冲刺**：9,613 条 / 96.1% 执行成功 / 真脆性 0；LLM 生成变体接入执行闭环（95/99）
- **SLT 黄金语料搬运（S7，四轮 2026-09-04~05）**：harness `tests/slt_corpus_runner.rs`（容错逐记录+分类台账）+ 1.1GB SQLite 语料；全套件 96.3%→**98.3%**（mismatch 清零）→ 大 sweep 161 万条 94.4%→**99.2%**。台账 mismatch 驱动 **10 项引擎正确性修复**：①DSQP 转译同字段多条件覆盖 ②approx 缓存 semantic_lookup 顶替精确查询 ③FilterOp AllOf 变体（静默丢条件）④开区间误闭 Between ⑤表达式投影路由（算术/CASE 投影静默返回全 NULL）⑥hash 折叠记录比对+值粒度展平 ⑦numeric_to_between 互补对误并 ⑧ORDER BY 投影序号静默丢排序键 ⑨DELETE 双修（无下推被当无 WHERE 全删+部分下推后静默忽略剩余条件删超集）⑩DSQP 出口 HashMap 键序随机→投影序漂移（serde preserve_order 全局 IndexMap；新建 router_projection.rs 恢复 SELECT 投影序）。回归 slt_correctness_regression_tests 6 条全绿；残留 delete 285 条（0.7% 时序深水区）+ 1846 exec_err（DF 执行能力差距）
- 全仓 `#[test]` 22,651（src 内嵌 6,544 + tests/ 集成 16,107）

### testhub：DSQP 原生协议测试平台（plan42，P0-P5 全 ✅ 2026-09-03~06）
- **v3 方案拍板**：数据面 100% DSQP 原生协议（actuate 建表 / insert 写入 / select 查询 / upsert 基线），服务端一行不改；testhub 顺带成为 DSQP 协议 7×24 常驻 soak（census 管 SQL 面，testhub 管原生协议面）
- **report CLI**（`src/bin/testhub_report.rs`，960 行，P2 初版 545 行后经 F1-③ 重试与 P3d 守卫扩展）：tpch/census/mutants/fuzz 四适配器 + delete-before-insert 幂等 + DUPLICATE_KEY 重试 + 网络失败 WARN 不阻断夜巡；nightly_watch.ps1 任务清单外置 tasks.json 接线
- **Dashboard 测试中心 5 页**：总览 / 趋势（基线±20% 阴影带+超标红点）/ run 详情 / 基线管理（只读防绕过）/ 失败台账；dsqpSelectAll v1.6 分页助手
- **基线自动回写**：7 天窗口 Rust 侧中位数 → upsert baselines 表；与 check 脚本 V5 棘轮双基线分工（json 归 V5 独占回写，防 history 清空）；SF=0.5 口径守卫堵 SF=3 毒数据
- **冷备周演练**：`benches/testhub_backup.sh` 停→冷拷→分离式重启→鉴权验证（引擎 .pksb 协议三缺口改判冷备，登记待发版修）
- **DSQP 缺口回流清单 G1-G3**：median/percentile 聚合缺失、无 UNIQUE 约束、create_table 拒收 timestamp 列型 + 字符串比较算子缺失
- > ✅ 注：testhub 交付物已入库——CLI/脚本/tasks.json 随 65a74777、dashboard 五页随 098599c9（2026-09-07 整理会话确认）；同日移除 testhub_start.ps1 硬编码 API key（改读 api_key.txt，对齐 backup.sh 模式）并经 filter-branch 清除全历史残留（未推送窗口内重写，零密钥入库；本行 hash 为重写后新值）

### 插件体系与安全（plan40）
- **读路径三挂载点**：on_query / before_scan / on_result，出口覆盖补全，select 10/10 绿
- **ColumnSecurityHook 资产**；官方插件挂靠 workspace：obs-prometheus + sec-xinchuang
- **安全审计准备包**：攻击面清单 × 防线矩阵 × 待修项对齐

### 收官与专项
- **plan24 权限系统整体收官**（plan38 S1-S3，2026-08-27）：policy EXPLAIN 可观测 / identity EAV 委派 / 条件脱敏三件套
- **plan29 流式执行已实施**：对拍 6/6 + TPCH_DIFF 22/22 绿；第四代流并发模型补记
- **plan33 rotation-clustering 门 #4 部分达标收口**（用户拍板 2026-08-26）：SF=0.5 地板归因 v2 盘格式解压税（非冷缓存非 recluster）

### 工程化与清理
- **深度 codeview 清账（2026-09-05，GLM 免费窗口三轮扫描）**：TODO 普查全库 11 处标记→4 活项全处置（admin backup/restore 死桩删除 F46 已拦截不可达、sm9 过期 P0 注记修正、crash_recovery undo 端到端测试补课 5 用例、cdc 陈旧引用）；隐形桩扫描 15 处定性零静默桩；注释引用核验 388 个 .rs 文件名→56 幽灵→16 处活指针修正（plan34/46 拆分后陈旧路径）；TTL S-3"instance-ize TODO"实锤早已完成、修两处撒谎注释；sm9 节点面 nonce 去重落地（verify_with_replay + NodeAuthenticator 持窗）+ verify_request 烧-nonce DoS 顺序修复（nonce 移到验签后登记）；plan48 立项登记两条密码学专项（常量时间秘密标量 / G2 批量配对）
- **i18n 生产消息英文化全仓扫尾**（60+ 串 / 9 crate），门禁零豁免
- pax_transcode v3 游标双重 + 4 块错位修复；RBAC 旧测试 11 红清零
- 全量 lib tests 分模块跑批脚本（Windows CRLF 坑修复）；nightly sancov 回归护栏
- 根目录构建缓存 / 一次性脚本清理，gitignore 补运行时垃圾

## v0.9.2 (2026-08-21) — 正确性大修 + 五债清零 + 版本工程起步

### 正确性修复（上线前测试与 J 系列审计挖出）
- **7 个静默正确性 bug**：scan_projected V3 全丢 / pushdown 谎报 Exact / RBAC grantable 反转 / G1 GSI 重复指针（UPDATE 后 SELECT 出 2 行）/ G6 冷表 $vector 静默丢 / H 系列写路径丢向量与 TTL / tiered 降级空壳块丢行（600K 对账差 0）
- **PaxBackend Decimal 列静默清零**（TPC-H 统一口径重跑挖出）
- **J1 钩子注入链恢复 + J2/J3 读写路径审计修复**，全部附复现测试
- **autocommit 脏回滚**（txn_id=None 不记快照）修复

### TPC-H 真实基准
- 完整 22 个标准查询全绿（SF=0.01 子集），中位 540ms，600K 行三方对账差 0
- DuckDB 同数据集基线入库（`benches/reports/tpch_compare_sf10_20260906.md`，三方对拍 SF=10：DuckDB 437ms vs PKS 1931ms = 4.42x），差距分析与口径说明诚实化

### 五债清零（代码质量超越一线门槛）
- **注释撒谎**：辩护性注释清除，文档与代码行为对齐
- **错误链**：外部库错误全部 `#[from]` 类型化变体（DataFusion/Arrow/BitcaskEngine/IoContext 等），pax_backend/saga/bitcask 100+ 处 `e.to_string()` 拍平清零；业务逻辑错误保留 `StorageError` 并入验收标准
- **死代码**：`unimplemented!`/骨架文件清零（`cargo check` 无死代码冒充实现）
- **测试命名**：src/ 内 bughunt 文件清零（51 个迁至 tests/bughunt/）
- **性能基线**：DuckDB 对比 + build_profile_report + monthly benchmark cron

### RLS 行级安全
- 默认行级安全 v2 全链路 + **P1a 身份组**（等价类双索引 + $in 注入 + 超管映射），17/17 攻击矩阵全绿
- 字符串 zone-map 剪枝（顺带修 2 个 pre-existing 假阴性）

### CI/工程加固
- 30+ 门禁全部阻塞化 + 13 workflow concurrency/timeout 加固 + flaky 登记制度 + merge queue 就绪
- cargo-udeps / doc-test / AUDIT-SOP 五债防复发 grep 门禁固化
- 构建瘦身：默认 bin 24→4，tiered 构建丢行修复 600K 对账差 0
- 双引擎写路径探针（Pax/bitcask 12 格）+ CI 回归 job
- **版本工程起步**：Cargo 包版本与 CHANGELOG 对齐（此前 Cargo=0.8.3 / CHANGELOG=v0.9.1 错位），git tag 从零建立

**完整提交明细**：`git log v0.9.1..v0.9.2`（40 commits）

## v0.9.1 (2026-08-13) — 性能基准诚实化 + ColumnarInsert 89x 性能修复

### 性能修复
- **ColumnarInsert 89x 提速**：`execute_columnar_insert` 逐行调 `insert_row`（每行 spawn rayon 构建 ColumnBlock）改为 `insert_batch`（一次性并行构建）。batch=1000 吞吐从 32K → 2.86M rows/s
- **insert_row doc 标注**：单条场景用 insert_row（每条 flush 保证读可见性），批量场景用 insert_batch（rayon 一次性构建）

### 性能基准（dsqp_e2e_bench，三写入路径公平对比）
- **行写 Bitcask**：DSQP Insert batch=1000 → **15.6M rows/s**（端到端含 DSQP 解析+校验+存储）
- **PAX 原生列写**：insert_many_typed 3列 batch=1000 → **1.8亿 rows/s**；25列 → **2100万 rows/s**
- **ColumnarInsert（DSQP 列写）**：batch=1000 → 2.86M rows/s（端到端含校验+类型转换）
- 列数-吞吐曲线：3列=1.8亿 / 10列=3300万 / 25列=2100万 / 50列=1680万 / 100列=631万

### 文档诚实化
- 7 个文档加测量口径说明（微基准 vs 端到端），引用 dsqp_e2e_bench 可复现数字
- ROADMAP1 "比传统数据库快 10-100 倍" → 架构差异说明 + 实测数字
- market-positioning PG 对比差距从 1600× 收敛到诚实但仍然亮眼的 ~100-200×

## v0.9.0 (2026-08-13) — 开源就绪：插件体系 + 国密 + 分布式 + 空间/图查询 + CI 加固

> 本版本是开源发布前的里程碑版本。涵盖插件优先架构确立、国密 feature 化、
> 分布式 Raft 安全修复、R-Tree/Cypher 功能补全、CI/CD 30 门禁加固、
> ARM64 信创交叉编译验证、全代码库逐行审计闭合。

### 架构与范式
- **插件优先范式确立**：PksHook 10 挂载点 + HookRegistry 统一钩子管道。权限/审计/加密/脱敏/CDC/监控等横切能力全部做成插件，主路径零改动（AGENTS.md 强制规范）
- **旧 HookManager 退役**：新 HookRegistry 默认接管，旧体系全删除（-526 行净删）
- **编译时按需打包**：crypto-gm（国密整体）、distributed、vector-search、graph、spatial 等 feature 正交化，9 种 feature 组合全编译通过

### 安全（国密 + RBAC + 审计）
- **国密 feature 化**：SM2/SM3/SM4/SM9 整体 gate 为 `crypto-gm` feature，关掉=纯明文+API Key 认证
- **SM9 双认证面**：用户会话（跳过每请求配对）vs 节点 Raft（每消息配对，默认关）
- **RBAC 权限系统**：内置角色护栏（BUILTIN_PUBLIC/READ_ONLY 不得含写权限，CI lint 防回归）
- **访问记录**：on_access 钩子，认证前凡到即记（含失败/拒绝）
- **审计日志**：Old/New Value + SM3 哈希链 + 影响行 + 操作人
- **SM3 哈希链真实实现**：替代假修复，链式 SM3(predecessor || current_value)

### 分布式（Raft 安全 + Multi-Raft）
- **Raft 安全修复**（7 项 P0/P1/P2/P3）：
  - 🔴 replicate_batch 假成功修复（majority 未达成返回 Err）
  - P0-1 Election Restriction + P0-2 Figure8 noop/term
  - P1-1 截断分叉 + P1-2 Snapshot InstallSnapshot 回退
  - P2-1 Stale Leader Read + P3 Pre-Vote
- **Multi-Raft per-shard**：独立选举 + per-shard coordinator + Multi-Raft 分发
- **自动分片分裂**：DML 热度记录 → 阈值触发 → split 翻倍，全链路接通
- **线性一致性测试**：并发写不丢 + Follower 一致性 + CRUD 链路 + commit 单调
- **gRPC 全链路**：GrpcTransport → RaftGrpcServer → CoordinatorRpcHandler 端到端验证

### 存储与查询
- **PaxBackend PAX 列存**：bitcask 是 L0 热区行缓冲（非独立 KV 引擎）
- **WAL 唯一在分布式入口**：GroupCommitWal（默认 1ms 窗口可配），引擎层无 WAL
- **R-Tree P1**：R* Tree 动态插入 + ChooseSubtree + Split + 惰性删除墓碑 + .pksr 持久化 + spatial_persist DSQP 操作符
- **Cypher WHERE 扩展**：支持 `>`/`<`/`!=`/`>=`/`<=`/`OR`/`IN`/`LIKE`（FilterExpr 表达式树 + 递归下降解析器）
- **PITR SQL**：DataFusion 原生 `FOR SYSTEM_TIME AS OF`（非 WAL 回放）
- **OCC 事务工作区**：显式事务写缓冲 + 快照隔离

### CI/CD 加固（30 门禁全阻断）
- **全部 30 CI 门禁移除 continue-on-error**：安全脚本 9 + 质量门 4 + 第三方工具 2 等
- **ARM64 信创交叉编译**：aarch64-unknown-linux-gnu + crypto-gm 全 feature 验证
- **Fuzz 扩展**：cargo-fuzz 3→10 targets（bitcask/pax_block/filter/compact/v3_scan/sql_parse/sm9_key）
- **覆盖率 98% 门槛**：cargo-llvm-cov + 回归检测（下降≤1%）
- **dudect 时序泄露**：SM4/SM2/SM3 常量时间验证（|tau| < 0.20）
- **failpoints 崩溃注入**：6 个 crash recovery 测试接通 CI
- **注释谎言防回归**：CLAIM:/INVARIANT: 标记必须附带可执行 assertion（CI lint）

### 审计闭合
- **全代码库逐行审计**（826/826 文件）：301 记录，假修复/未修复清零
- **A75 修复**（最后一个假修复）：事务 save_to_snapshot 脏读——autocommit 不污染活跃事务快照

### Phase 2-3 路线图（7 个 demo）
- **Phase 2-A** GPU vs CPU vs HNSW 向量检索对比基准
- **Phase 2-B** 多形态内核演示（write-once-deploy-anywhere）
- **Phase 2-C** 国密全栈演示 + 信创合规文档
- **Phase 2-D** PksHook 插件生态（RateLimitHook + plugin_template）
- **Phase 3-A** PITR 时间旅行查询演示
- **Phase 3-B** Serverless 冷热分层演示
- **Phase 3-C** AI 原生查询优化器 + 向量化执行演示

---

## v0.8.4 (2026-08-03) — 迁移调度增强 + 版本管理

### Plan3 §7 调度器增强
- **增量同步**：`ScheduleRule` 新增 `incremental` + `timestamp_field` + `last_sync_time`，自动生成 `WHERE field > last_sync_time`
- **失败重试**：`max_retries` + `retry_backoff_secs`，指数退避 `backoff * 2^(attempt-1)`
- **Webhook 通知**：`notify_url`，任务完成后 POST JSON 到指定 URL
- **前端表单**：`/migration-schedules` 新建规则支持增量/重试/通知字段

### Plan3 §9 迁移版本管理
- **MigrationVersion 实体**：新增 `__migration_versions` 系统表，记录每次成功导入
- **版本自动生成**：任务 Completed 后自动写入版本记录（`rollback_script`、`note`）
- **API**：`GET /api/migration/versions?target_table=xxx`
- **前端页面**：`/migration-versions` 按表筛选 + 版本详情

### 其他修复
- **Parquet 导出**：替换假 IPC StreamWriter 为真 `parquet::arrow::ArrowWriter`
- **rows_skipped 统计**：`write_batch_isolating_errors` 逐行回退，真实统计跳过行数
- **total_rows 探测**：`count_source_rows` 在导入前填充 `task.total_rows`，进度条百分比有效

---

## v0.8.3 (2026-07-03) — DSQP 规范完整性修复 + 文档一致性

### DSQP 规范修复
- **graph 操作 kg_add action 路由修复**：`route_graph()` 新增 `kg_add` 检查，正确路由到 `KgAddTriple`
  - 修复前：`{"operation": "graph", "action": "kg_add", "subject": "...", "predicate": "...", "object": "..."}` 错误路由到 `KgQuery`
  - 修复后：正确路由到 `KgAddTriple`，符合 DSQP v1.5 规范
  - 影响文件：`src/mcp/server/tools_route.rs`

- **watch 操作 SSE 推送模式完整实现**：
  - `execute_observe()` 新增返回字段：`push_url`（SSE 端点）、`status: "active"`
  - 新增 HTTP 端点：`GET /dsqp/events/:subscription_id`（SSE 推送）
  - 新增函数：`handle_sse_events()` 处理 SSE 事件流推送
  - 影响文件：`src/executor/agent_memory.rs`、`src/mcp/http.rs`

### 文档一致性修复
- **操作数量对齐**：统一所有文档中的操作数量声明
  - MCP 层暴露：**9 个高层操作**（insert/query/update/delete/transact/memory/watch/graph/actuate）
  - 内部实现：**65 个 DsqpOperation**
  - 修复文件：`docs/llms.txt`、`docs/llms-full.txt`、`docs/architecture.md`、`docs/deep-dive/architecture-decisions.md`、`docs/deep-dive/mcp-protocol.md`、`src/mcp/server/tools_route.rs`

### DSQP 规范完整度
- **修复前**：95~97%（8.5/9 操作完整）
- **修复后**：**100%（9/9 操作完整）** ✅

### 规范符合性验证

| 操作 | DSQP v1.5 要求 | 实现状态 |
|---|---|---|---|
| insert | 单条/批量/upsert/kg/columnar | ✅ 完整 |
| query | 基本/向量/全文/混合/聚合 | ✅ 完整 |
| update | filters 必填 + 8 个原子操作符 | ✅ 完整 |
| delete | forget/drop_table/drop_view | ✅ 完整 |
| transact | saga/pipeline/begin/commit/rollback | ✅ 完整 |
| memory | remember/recall/forget + 记忆衰减 | ✅ 完整 |
| watch | pull/poll/push/stop + SSE | ✅ 完整（已修复） |
| graph | kg_add/kg_query/kg_path/GraphRAG | ✅ 完整（已修复） |
| actuate | 沙箱四层防护 | ✅ 完整 |

### 新增 HTTP 端点
- `GET /dsqp/events/:subscription_id` — SSE 推送端点（DSQP 规范要求）

---

## v0.8.2 (2026-06-25) — SM9 合规修复 + Plan 11 发布准备

### 重大变更
- **SM9 H1 哈希修复**：`hash_to_scalar` 改为 `(v mod (n-1)) + 1` 标准公式，`reduce_40bytes` 重写为 5-chunk 迭代归约，与 emmansun/gmsm 完全对齐
- **SM9 用户密钥生成修复**：`generate_user_key` 新增 `ks` 乘法，修正公式为 `ds = [ks · (ks+H1)^{-1} mod n] · G`
- **SM9 签名公式修复**：`S = [l] · dB`（其中 l = r - h），移除错误的 `l^{-1}` 逆元计算
- **H2 输入顺序修正**：统一为 `H2(M || w)` 标准顺序，移除 ID 前缀

### 测试与验证
- 新增 `sm9_reference_vector_tests.rs`，包含 9 个测试用例（8 个通过，1 个忽略）
- H1/H2 与 gmsm 参考向量逐字节一致
- 用户私钥 ds.x/ds.y 与 gm-sm9 参考值完全匹配
- 签名-验签往返测试通过
- Fp12/GT 配对输出与 sm9_core 参考向量一致

### 发布准备
- Cargo.toml 版本号统一为 0.8.2
- 新增 LICENSE 文件（Apache-2.0）
- 新增 examples/ 目录，包含 3 个示例文件
- README.md 更新：版本徽章、Edition 2024、项目结构
- cargo fmt / cargo clippy 零警告

## v0.8.1 (2026-06-13) — 7 层最终 3 篇论文补全 + 全模块接入

### 重大变更
- **搜索层**：HNSW 新增 Patience in Proximity（ECIR 2025）质量饱和度早停 + Revisiting PG Construction（VLDB 2025）RNG 遮挡剪枝构建加速 5.6x
- **参数层**：新增 DOT（VLDB 2025）RFECV 动态旋钮选择，先剪掉不重要参数再搜索
- **全模块接入**：所有 8 个论文模块全部接入数据库主数据流

### 论文实现（3 篇，补全 7 层最后空白）

| # | 论文 | 会议 | 实现位置 | 功能 |
|---|------|------|---------|------|
| 1 | **Patience in Proximity** | ECIR 2025 (Waterloo) | hnsw.rs | HNSW 搜索质量饱和度早停，减少无效探索 |
| 2 | **Revisiting PG Construction** | VLDB 2025 (CUHK) | hnsw.rs | RNG 遮挡检测 + 双向连接优先剪枝，构建加速 5.6x |
| 3 | **DOT** | VLDB 2025 (Orange/Inria) | litune.rs | RFECV 参数重要性评估，减少调参搜索空间 |

### 全模块接入清单

| 模块 | 接入位置 | 接入方式 |
|------|---------|---------|
| **quake_adaptive** | ivf_pq.rs, learned_index_pla.rs, engine_router.rs | Quake→IVF-PQ分区统计, LAI v2→PLA查询预测, UTune→引擎路由选择 |
| **self_learning** | transql.rs | classify_query()推荐策略, feedback()反馈结果, check_drift()漂移检测 |
| **pdx_layout** | store.rs | VectorStore insert→PDX写入, search→PDX维度剪枝搜索 |
| **turbo_quant** | store.rs | insert→量化码生成, search→量化预过滤加速 |
| **graph_gnn_rag** | graph_vector.rs | GNN-RAG→图检索增强, DIGRA→范围过滤索引 |
| **ensemble_bloom** | store.rs, self_learning.rs | Ensemble LBF→插入/预过滤, Lethe→持续学习防遗忘 |
| **HIRE/Self-Designing** | bitcask/region/types.rs | 训练→自动选择最优索引, 查询→PLA预测+二分保底 |
| **WALDEN** | bitcask/region/types.rs | 工作负载感知索引重排序 |

### 改动文件

| 文件 | 变更 |
|------|------|
| `src/storage/vector/hnsw.rs` | search_layer_from 加 Patience 早停 + optimize_revisiting_pg() RNG 剪枝 |
| `src/storage/vector/litune.rs` | 新增 DotKnobSelector — RFECV 参数重要性评估 |
| `src/storage/vector/store.rs` | 接入 PDX + TurboQuant + Ensemble LBF 到插入/搜索路径 |
| `src/storage/vector/self_learning.rs` | 接入 Lethe 持续学习到 feedback_query 循环 |
| `src/storage/vector/ivf_pq.rs` | 接入 Quake 分区管理 |
| `src/storage/vector/engine_router.rs` | 接入 UTune 索引选择 |
| `src/storage/vector/transql.rs` | 激活 6 个自学习模块 |
| `src/storage/bitcask/region/types.rs` | 接入 HIRE + Self-Designing |

## v0.8.0 (2026-06-13) — 10 篇顶论深度实现

### 重大变更
- **索引层**：HIRE 混合学习索引（SIGMOD 2026）+ Self-Designing 自设计索引（SIGMOD 2026）
- **量化层**：TurboQuant 数据无关向量量化（ICLR 2026, Google）+ HPC-ColPali 多向量压缩
- **图检索层**：GNN-RAG 图神经检索（ACL 2025）+ D-RAG 可微检索（EMNLP 2025）+ DIGRA 动态图索引（SIGMOD 2025）
- **GPU 层**：GustANN GPU+SSD 协同搜索（SIGMOD 2025, 清华）
- **数据结构层**：Ensemble LBF 集成布隆过滤器（ICML 2025）
- **持续学习层**：Lethe 可塑性持续学习（KDD 2026）

### 论文实现（10 篇）

| # | 论文 | 会议 | 实现位置 | 功能 |
|---|------|------|---------|------|
| 1 | **HIRE** | SIGMOD 2026 | learned_index_pla.rs | 学习索引 + 二分保底，尾延迟降 98% |
| 2 | **Self-Designing** | SIGMOD 2026 | learned_index_pla.rs | 自动搜索最优索引结构 |
| 3 | **TurboQuant** | ICLR 2026 | turbo_quant.rs | 数据无关 3-bit 向量量化 |
| 4 | **HPC-ColPali** | KDD 2025 | turbo_quant.rs | 多向量文档压缩 + 剪枝 |
| 5 | **GustANN** | SIGMOD 2025 | turbo_quant.rs | GPU+SSD 协同搜索调度 |
| 6 | **GNN-RAG** | ACL 2025 | graph_gnn_rag.rs | GNN 消息传递图检索 |
| 7 | **D-RAG** | EMNLP 2025 | graph_gnn_rag.rs | Gumbel-Softmax 可微检索 |
| 8 | **DIGRA** | SIGMOD 2025 | graph_gnn_rag.rs | 范围过滤动态图索引 |
| 9 | **Ensemble LBF** | ICML 2025 | ensemble_bloom.rs | 多 oracle 集成布隆过滤器 |
| 10 | **Lethe** | KDD 2026 | ensemble_bloom.rs | 可塑性感知持续学习 |

### 改动文件

| 文件 | 变更 |
|------|------|
| `src/storage/learned_index_pla.rs` | 新增 HireIndex + SelfDesigningIndex |
| `src/storage/vector/turbo_quant.rs` | 新增 TurboQuantizer + MultiVectorCompressor + GustAnnScheduler |
| `src/storage/vector/graph_gnn_rag.rs` | 新增 GnnRagRetriever + DifferentiableRetriever + DigraIndex |
| `src/storage/vector/ensemble_bloom.rs` | 新增 EnsembleLearnedBloomFilter + LetheContinualLearner |
| `src/storage/vector/mod.rs` | 注册 4 个新模块 |

## v0.7.1 (2026-06-13) — 6 层深度论文实现（6 篇论文）

### 重大变更
- **搜索层**：HNSW 新增 Ada-ef（SIGMOD 2026, Waterloo），分布感知动态 ef，延迟降 4x
- **语义层**：新增 vCache（Berkeley）动态阈值 + SmartCache（NeurIPS 2025）上下文感知缓存
- **索引层**：新增 Quake（SIGMOD 2026）自适应分区 + LAI v2（arXiv 2025）查询负载预测 + UTune（复旦+MSRA 2026）不确定性索引选择

### 论文实现（6 篇，按层次分布）

| 层次 | 论文 | 会议 | 实现位置 | 功能 |
|------|------|------|---------|------|
| 搜索层 | **Ada-ef** | SIGMOD 2026 | hnsw.rs | 分布感知动态 ef，简单查询快 4x |
| 语义层 | **vCache** | Berkeley | semantic_cache.rs | 每条目独立学习最优匹配阈值 |
| 语义层 | **SmartCache** | NeurIPS 2025 | semantic_cache.rs | 上下文感知多轮对话缓存 |
| 索引层 | **Quake** | SIGMOD 2026 | quake_adaptive.rs | 分区自适应 split/merge |
| 索引层 | **LAI v2** | arXiv 2025 | quake_adaptive.rs | EWMA 查询负载预测 + 预构建索引 |
| 索引层 | **UTune** | arXiv 2026 | quake_adaptive.rs | 不确定性感知索引选择 |

### 改动文件

| 文件 | 变更 |
|------|------|
| `src/storage/vector/hnsw.rs` | 新增 compute_ada_ef()，search() 动态 ef |
| `src/storage/vector/semantic_cache.rs` | 新增 VCacheThresholdManager + SmartCacheManager |
| `src/storage/vector/quake_adaptive.rs` | 新增 QuakePartitionManager + QueryWorkloadPredictor + UTuneIndexSelector |
| `src/storage/vector/mod.rs` | 注册 quake_adaptive 模块 |

## v0.7.0 (2026-06-13) — 自学习自优化引擎（6 篇论文）

### 重大变更
- **自学习引擎**：新增 `self_learning.rs`，统一管理 6 个自学习/自优化模块
- **ESTune 贝叶斯早停**：差参数配置不跑完就淘汰，调参效率 3-5x 提升
- **SEFRQO 自进化查询优化器**：从执行反馈中学习最优查询策略
- **NeurDB 漂移检测**：自动检测数据/工作负载漂移并触发微调
- **λ-Tune 工作负载调参**：根据查询画像自动推荐 HNSW/IVF 参数
- **Gen-DBA 统一学习框架**：5 种学习任务共享特征提取和在线更新
- **MAML 少样本适应**：5 次迭代快速适应全新工作负载

### 论文实现（6 篇，全部接入 TranSQL+ 引擎）

| # | 论文 | 会议 | 实现模块 |
|---|------|------|---------|
| 1 | ESTune (贝叶斯早停调优) | SIGMOD 2026 (OceanBase) | ESTuneManager |
| 2 | SEFRQO (自进化查询优化器) | SIGMOD 2026 (USC/UPenn) | QueryPlanLearner |
| 3 | NeurDB (漂移检测) | CIDR 2025 (NUS) | DriftDetector |
| 4 | λ-Tune (工作负载调参) | SIGMOD 2025 (Cornell) | WorkloadTuner |
| 5 | Gen-DBA (统一学习框架) | VLDB 2026 (Purdue) | UnifiedLearner |
| 6 | Self-Healing MAML (少样本适应) | arXiv 2026 | FewShotAdapter |

### 改动文件

| 文件 | 变更 |
|------|------|
| `src/storage/vector/self_learning.rs` | 新增：6 个自学习模块 + SelfLearningEngine 统一入口 |
| `src/storage/vector/transql.rs` | 修改：集成 SelfLearningEngine |
| `src/storage/vector/mod.rs` | 修改：注册 self_learning 模块 |

## v0.6.2 (2026-06-13) — PDX 列式向量 + WALDEN 工作负载感知 + MicroNN 混合搜索优化

### 重大变更
- **PDX 维度垂直存储布局**：向量按维度连续存储，PDX-BOND 维度剪枝搜索比传统布局快 40%+
- **WALDEN 工作负载感知索引**：学习索引自动追踪访问频率，热点 key 查找更快（每 1000 次查询自动重排序）
- **MicroNN 混合搜索优化器**：根据过滤选择性自动选择 pre-filter/post-filter/FAVOR 执行策略

### 论文实现（3 篇，全部接入查询执行流水线）

| # | 论文 | 会议 | 实现模块 | 接入位置 |
|---|------|------|---------|---------|
| 1 | PDX (Partition Dimensions Across) | SIGMOD 2025 | PdxStore + PdxBlock + PDX-BOND 维度剪枝 | `src/storage/vector/pdx_layout.rs` |
| 2 | WALDEN (Workload-Aware Learned Index) | 2026 | WaldenIndex 工作负载感知重排序 | `src/storage/learned_index_pla.rs` → Bitcask SortedFieldIndex |
| 3 | MicroNN (混合搜索优化) | SIGMOD 2025 (Apple) | HybridSearchOptimizer + BalancedPartition + SharedPartitionScan | `src/storage/vector/hybrid_optimizer.rs` → VectorStore.search_filtered |

### 额外实现（MicroNN 可选模块）

| 模块 | 功能 | 文件 |
|------|------|------|
| HybridSearchOptimizer | 选择性采样 + pre/post-filter 自动切换 | `hybrid_optimizer.rs` |
| BalancedPartition | IVF-PQ 平衡分区分配 | `hybrid_optimizer.rs` |
| SharedPartitionScan | 批量查询共享分区扫描 | `hybrid_optimizer.rs` |

### 评估后不采纳（2 篇 + MicroNN 磁盘驻留部分）

| 论文/部分 | 原因 |
|-----------|------|
| PostgreSQL-V (CIDR 2026) | pks-db 已是解耦架构，无需额外一致性层 |
| TieredKV (SIGMOD 2025) | Bitcask 已有 RegionManager 分层管理 |
| MicroNN 磁盘驻留 IVF | pks-db 已有 DiskANN 做磁盘向量搜索，不需要第二套 |
| MicroNN SQLite 底层 | pks-db 有自己的 Bitcask + PAX 引擎 |

## v0.6.1 (2026-06-13) — 7 篇顶会论文集成 + 查询推理增强

### 重大变更
- **TranSQL+ v2 在线学习推理引擎**：从硬编码规则升级为在线学习分类器 + RL 自动调参
- **Bitcask 学习索引加速**：SortedFieldIndex 增加 PLA + LIPP 学习索引，范围查询自动加速
- **语义近似缓存**：精确匹配失败时自动匹配相似查询缓存

### 论文实现（7 篇，全部接入查询执行流水线）

| # | 论文 | 会议 | 实现模块 | 接入位置 |
|---|------|------|---------|---------|
| 1 | Google Proxy Model | SIGMOD 2026 | softmax 线性分类器 | TransSQL+ QueryClassifier |
| 2 | DobLIX RL Agent | VLDB 2025 | UCB1 多臂老虎机 | TransSQL+ intent_to_params |
| 3 | DobLIX PLA | VLDB 2025 | Greedy PLA 训练 | SortedFieldIndex.find_range |
| 4 | LIPP | SIGMOD 2021 | 精确映射消除 last-mile | SortedFieldIndex.find_exact |
| 5 | HIRE Hybrid Nodes | 2025 | 自适应索引策略切换 | learned_index_pla.rs |
| 6 | SRM 蒸馏 | 170 篇综述 | 纯矩阵推理模型 | learned_index_pla.rs |
| 7 | UQE 语义近似 | NeurIPS 2024 | 余弦相似度缓存匹配 | approx_query_cache.rs |

### 改动文件
- `src/storage/vector/transql.rs` — softmax 在线分类器 + RerankLearner + UCB1 RL Agent
- `src/storage/learned_index_pla.rs` — PiecewiseLinearIndex + LippIndex + HybridIndexRouter + TinyInferenceModel (新文件)
- `src/storage/bitcask/region/types.rs` — SortedFieldIndex PLA/LIPP 增强
- `src/storage/bitcask/region/helpers.rs` — 封印时自动训练学习索引
- `src/storage/approx_query_cache.rs` — 语义近似缓存匹配
- `src/executor/vector_ops.rs` — TransSQL+ 接入 VectorSearch 执行流程

## v0.3.2 (2026-06-05) — 自研 Bitcask 存储引擎 + KV 分离

### 重大变更
- **emdb → 自研 Bitcask 引擎**：基于 emdb 设计思想自研底层存储引擎，不直接使用 emdb
- emdb 源码（`crates/emdb/`）保留供参考，后续移除

### 新增功能

#### Phase 1: Schema 注册层
- `src/entity.rs` — EntityDef / FieldDef / RelationGraph / BFS JOIN 路径推导

#### Phase 2: Region 管理层
- `src/storage/bitcask/region.rs` — RegionManager / RegionMeta / RegionState
- 记录指针打包：高 16 bit region_id + 低 48 bit offset

#### Phase 3: 字段索引 + Zone Map
- `src/storage/bitcask/field_index.rs` — FieldIndexManager / PostingList + AND/OR/NOT 集合查询
- Zone Map 集成在 region.rs — key 级 + 字段级 min/max 统计剪枝
- 命名空间持久化 indexed_fields（JSON 编码存入 Namespace payload）

#### Phase 4: DSQP 执行引擎
- `src/executor.rs` — 事务 / 批量 / CRUD 执行
- `src/protocol.rs` — DSQP v0.5 协议完整解析（多表 filters、$or/$and/$not/$nin/$exists/$regex）

#### Phase 5: KV 分离（WiscKey 风格）
- `src/storage/bitcask/vlog.rs` — VLogManager / VLogSegment / VLogRef
- >= 4KB 大 value 自动分离到独立 vLog segment，journal 只存 10 字节 VLogRef
- 读取路径透明：上层无需感知分离

#### 基础设施
- `src/storage/bitcask/engine.rs` — PksEngine 核心引擎（CRUD / iter / compact / recovery / 多命名空间）
- `src/storage/bitcask/format.rs` — 紧凑帧格式（PKS 魔数、ns_id u16、key_len u16、4 种 tag）
- `src/storage/bitcask/index.rs` — 64 shard seqlock 开放寻址哈希索引
- `src/storage/bitcask/journal.rs` — WAL + Group Commit（append_batch + 定时 flush）
- `src/storage/bitcask_backend.rs` — StorageBackend trait 统一接口

### 性能对比（vs emdb）

| 测试项 | pksdb | emdb | 倍率 |
|--------|-------|------|------|
| 小 value 插入 | 1,704K ops/s | 277K ops/s | **pksdb 6.1x** |
| 1 万条连续插入 | 1,655K ops/s | 228K ops/s | **pksdb 7.2x** |
| 批量插入 100 条 | 604 ops/s | 51 ops/s | **pksdb 11.8x** |
| 点查读取 | 2,129K ops/s | 6,255K ops/s | emdb 2.9x |
| 大 value 读取 | 1,813K ops/s | 4,859K ops/s | emdb 2.7x |
| 大 value 插入 | 48K ops/s | 111K ops/s | emdb 2.3x |

### 相对 emdb 的改进
- ns_id u32 → **u16**（每条记录节省 2 字节）
- key_len u32 → **u16**（每条记录节省 2 字节）
- Group Commit 退化为 OnEachFlush → **真正 group commit**
- 单 journal 文件 → **多 Region 文件**（旋转/封印/独立管理）
- 全部内联 → **>= 4KB 自动 KV 分离**（WiscKey）
- 无 → **字段索引 PostingList + AND/OR/NOT**
- 无 → **Zone Map min/max 剪枝**
- 无 → **加密 tag bit 7 预留**

### 测试覆盖
- 11 个集成测试文件（basic_crud / batch_insert / compact / field_index / kv_separation / namespaces / persistence / region / scan_range / transaction / zone_map）
- 64 集成测试 + 66 单元测试 = **130 tests, 全部通过**

### 待优化（v0.3.3）
- **Opt-1**: zerocopy get（消除 read_value_at 的 memcpy）→ get ~3x 提升
- **Opt-2**: VLog 读取缓存（mmap 映射 vLog segment）→ 大 value get 优化
- **Opt-3**: VLog 批量写入（append buffer 攒批）→ 大 value insert ~2x
- **Opt-4**: inline cache（moka 热点 value 缓存）→ 高频读取零拷贝
