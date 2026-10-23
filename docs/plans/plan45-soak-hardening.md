# Plan 45 — 浸泡线加固：增长台账 × 后台维护调度器 × soak 深度

> **日期**：2026-09-05 ｜ **状态**：🟢 S1 ✅ + S2a ✅ + S3 ✅ + **S4a 🟡 骨架落地、零接线（2026-09-06 全量验证诚实化修正：原 ✅ 偏宽）**——`crates/pks-engine/src/memory_arbiter.rs`（185 行，try_reserve/release/register + 3 单测）在位，但全仓除自身文件**零引用**、`[memory] total_budget_mb` 配置解析点不存在（§2-4 的配置面与"各池上报+周期日志"验收面均未接线，接线归 plan46 嵌入式战役④）；**S4b/c 未做**（待嵌入式战役定预算默认值后接线）；**S2b/M1/M4/M5 随 plan43 M 线降观察**（v8 终局 24h peak=469MB，条件分支表第一行）
> **立项修正记录**：S2 原案"统一后台维护调度器"经侦察**作废**——bitcask 已有完备 GcWorker（双模式+MVCC 让路+Drop 停止），不重复造轮子；真实缺口=默认面静默（S2a 已补）+ pax 侧后台化（S2b=M4 后台版）。
> **附带修复**：testhub 固定二进制原指 `target\release\pks-db.exe` 本体——运行实例锁文件，每次 release 编译撞 os error 5（2026-09-04 实证）。已拷至 `F:/datachain/testhub-data/bin/pks-db.exe` 并改 `benches/testhub_start.ps1` 指向固定拷贝（运行实例不中断，下次重启生效）。
> **来源**：plan43 E 线（执行层）/M 线（存储池化）之后的浸泡维度差距盘点——对照 Postgres（autovacuum/bgwriter/checkpointer）、RocksDB（compaction 线程组）、DuckDB（独立 vacuumer + checkpoint 线程）。
> **铁律**：同 plan43（file:line 亲核、每刀独立验证、汇报部分完成禁说全绿）。

---

## 1. append-only / journal 增长台账（2026-09-04 盘点，v6 教训系统化）

> v6 死因之一"审计无上限"是打补丁修的（soak env AUDIT_MAX=5000）。本台账回答"全部结构是否都有界"。**盘点口径：默认配置开箱行为**（非 soak 定制 env）。

| # | 结构 | 锚点（2026-09-04） | 增长边界 | 判定 |
|---|---|---|---|---|
| 1 | 审计热表 | crates/pks-common/src/audit_config.rs:38（max_entries）、:57（Default=0） | retention_days/max_entries 双 GC，**>0 才有 GC 线程；默认 0/0=无限累积** | 🔴 默认面无界 |
| 2 | 访问记录 | crates/pks-executor/src/audit/audit_log.rs:484（record_access→AuditEntry record_type="access"） | **与审计同热表同池**；每请求一条（含读/失败），量级≫数据审计 | 🔴 同上；且 soak 里这是主力写入（v6 死因真身） |
| 3 | WAL journal（bitcask） | gc_worker/worker.rs:10/128（GcWorker 双模式：RegionManager dead-ratio / 回调 sealed-count）；open.rs:103（内存）/:179（磁盘）两路接线；阈值 DEFAULT_GC_SEALED_THRESHOLD=4（open.rs:19）；MVCC TimestampOracle 活跃事务让路（open.rs:110-119） | 框架完备；**但 profile 默认关**：Embedded/Standard=false、Server=true 60s（profile.rs:115/130/145）——Standard 是多数部署默认档 | 🟡 能力在、默认关、关时**静默无日志**（S2a 补可观测） |
| 4 | txn_journal | crates/pks-bitcask/src/bitcask_backend/txn_journal.rs:507（maybe_compact） | COMPACT_THRESHOLD 阈值自动压缩（.wal.tmp→rename 原子） | ✅ 有界 |
| 5 | ApproxCache | crates/pks-approx/src/approx_query_cache/cache.rs:273 | max_entries + LFU(对数阻尼)0.7/LRU(指数衰减)0.3 淘汰 | ✅ 有界 |
| 6 | watch 订阅 | F39 修复（上限 50 + 释放）——本轮未重锚 | 50 | ✅（按 F39 记忆） |
| 7 | pax blocks / key_index | crates/pks-storage/src/pax_backend/pax_table.rs:329-331（delete→reclaim+key_index.remove） | 写路径内联回收（v7 修复后 300MB 平台实证） | ✅（M4 桩=惰性 repack 增强） |
| 8 | record_cache / deleted_keys | open.rs:46,49（plan43 前稿锚点） | 无界 | 🟠 M3 刀位在案（plan43 §5，gated by v8 终局归因） |
| 9 | 审计 WORM 归档 | audit_config.rs（archive_dir，audit_{ts}.jsonl） | 归档持续追加（量级=热表驱逐量，0.11MB/条定价已注） | 🟡 合规设计即如此，磁盘水位观察 |
| 10 | metrics 累加器 | crates/pks-executor/src/dispatch.rs:276（record_metrics） | 未深核（本轮标注） | 🟡 待核 |
| 11 | entity_graph / schema 注册 | executor admin | 表数（DDL 界） | ✅ 天然有界 |
| 12 | 后台线程生命周期 | crates/pks-distributed/src/background.rs:43-46（StopFlag+Drop guard 模式） | 线程=进程界；测试 Drop 防泄漏先例 | ✅ |

**台账结论**：内存面已知无界 = #1/#2（默认）与 #8（M3 在案）；磁盘面 = #3（WAL region）与 #9（WORM 归档，by design）。**立即修 = #1/#2 的可观测性**（S1）；**#3 归后台调度器首刀**（S2）。

## 2. 分期

### S1（当日）：审计 GC 未配置启动 WARN —— 零语义变更
默认 0/0 保留（合规语义"全量保留"是有意设计，audit_config.rs:31-34 注释），但 `AuditLogManager` 初始化时若双 0 打一次 `tracing::warn!`（含 0.11MB/条定价与建议配置）。夜巡 transcript 是事实源，WARN 必被捕获——下一个 v6 在死之前就会被看见。
验收：check --lib 绿；单测断言 warn 路径（双 0 触发 / >0 不触发）。

### S2a（当日）：bitcask 后台 GC 未启用 WARN —— 与 S1 同构的可观测性刀
**立项修正记录**：S2 原案"WAL compact 自动化首刀"**作废**——侦察发现 GcWorker 框架已完备（worker.rs 双模式 + MVCC 让路 + Drop 停止），再造统一调度器=重复造轮子。真实缺口收窄为：①Standard/Embedded 档默认关且**静默**（返回 None 无任何日志，部署者不知道 region 只增不减）；②pax 侧无后台化（=plan43 M4 后台版，v8 归因后定档，本 plan 不重复登记）。
改法：open.rs 两处 `GcWorker::start_with_callbacks` 返回 None 时（profile 关）`tracing::warn!` 一次（profile 名 + 建议）。零行为变更。
验收：check --lib 绿；现有 gc 测试不回归。

### S2b（登记，随 plan43 M 线走）：pax 侧后台 repack
M4（水位惰性 repack）的后台版。v8 终局归因定档（plan43 §5 条件分支表）。

### S3 ✅（2026-09-04 当日）：soak 深度扩展——真 kill -9 恢复 + 重启 RSS 基线

`tests/soak_kill9_recovery_tests.rs` 4/4 绿：
- **kill9_recovery_preserves_durability**：`current_exe` 自 spawn 子进程写 200 条+flush → 落 ready 信号 → 父进程 `Child::kill()`（=TerminateProcess，无清理硬杀）→ reopen 对账：flush 集全存活（WAL 承诺）、无结构损坏；未 flush 尾批允许丢（不断言）
- **restart_rss_baseline_stable**：子进程 open→churn 300→采样→drop→reopen→churn 300→采样，两次工作集漂移 <64MB（泄漏金标准的粗基线版；精确归因归 soak 遥测）
- 手法沉淀：父子协调走信号文件（kill 场景 stdout 管道不可靠）；RLS 闸门用 `scope_with_auth_sync(super_admin)` 过（soak_tests 同款）；RSS 采集 tasklist CSV 按 `","` 分隔+数字过滤（千分位逗号坑，soak_tests 同款解析）
- testhub 适配器接线：留待夜巡接线轮（新 workload 报 testhub 的 tasks.json 注册即可）

### S4（设计定稿 2026-09-04，待评审后开工）：全局内存仲裁

**现状锚点**：查询级 FairSpillPool 只在 bench 的 DF runtime 配过（tpch_dataset.rs:362 `datafusion_fair_spill_runtime`）；引擎侧无总账（grep memory_pool 唯一命中 = CXL 可选池 builder.rs:65）。M 线修单点无界，"每池有界 ≠ 总和有界"。

**设计**（三级降级 + 注册式记账）：
1. `MemoryArbiter`（pks-engine 新模块）：`total_budget`（AtomicU64）+ 注册式分池记账（各池 `try_reserve(bytes)/release(bytes)`，arbiter 持总余量）
2. 三级降级：**软限**（占用 >80% → 广播驱逐事件，缓存类池响应释放）→ **硬限**（>95% → 查询池转溢写/排队）→ **拒绝**（>98% → 写路径降级报错而非 OOM）
3. 注册面候选：pax 块缓存 / record_cache（M3 落地后接入）/ GcWorker compact 峰值护栏（全量重建的内存上限，同一解法覆盖 §1#3 compact 峰值风险）/ DF RuntimeEnv 查询池（external 模式挂接）
4. 配置：pks.toml `[memory] total_budget_mb`（默认 0=关，显式开——嵌入式零意外原则，与 GcWorker/审计 GC 同哲学）
5. 分期：S4a 纯记账可观测（各池上报+周期日志，零降级逻辑）→ S4b 软限驱逐 → S4c 查询溢写联动

**验收**：多池并发压测下进程 RSS 封顶预算 ±10%；单池负载（bench 全套）无回归。
**风险**：漏 release = 假性耗尽（各池 release 须 Drop guard 包）；与 DF 内置池双重记账（DF 池以 external 记账挂 arbiter，不再自持预算）。

## 3. 关联
- plan43（M 线刀位 M3/M4 与本 plan S2 互通：M4 惰性 repack 的后台版=调度器注册项）
- plan44（DuckDB 对标；WAL compact 自动化对照 RocksDB compaction 线程组）
- v6/v7/v8 soak 谱系（soak-v6-death-fixes 记忆）：#1/#2 即 v6 死因的默认面收口
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-bitcask/src/bitcask_backend/m3_cache_bounds.rs:5`
  - `crates/pks-executor/src/audit/audit_log/manager_gc.rs:5`
  - `crates/pks-engine/src/memory_arbiter.rs:28`
- **登记册 note**：S1/S2a/S3✅;S4a骨架零接线/S2b=M4待
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

