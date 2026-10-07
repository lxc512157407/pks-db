# OLTP 决策文档 §七 最小验证执行报告（2026-10-02）

> 执行 [`oltp-track-decision-20261002.md`](oltp-track-decision-20261002.md) §七 四项待办中的三项（runner 增量落盘因同事 WIP 占用文件绕行）。
> 全部结论有可复现测试锚点；`cargo check --lib` 全仓零错误。

## 结论速览

| 验证项 | 结果 | 对决策文档的影响 |
|:---|:---|:---|
| pax.wal 保序判据 | **绿（5/5）**：D4 已端到端根治 | §三 WAL 段过时；§六.4「独立立项修保序」可勾销 |
| 热区写重定向吞吐 | **61 → 330,734 ops/s**（不含 WAL）；**71 ops/s（含同步 WAL）** | §四"热区 5.5 人月"的成本结构需重估：WAL 记账是关键设计项 |
| rotate 合并正确性 | **缺陷证实**：冷旧+热新序列净丢更新 | "rotate 基础设施现成"被证伪，列为产品化前置修复项 |

## 1. pax.wal 保序：D2 注释过时，D4 已根治

判据（决策文档原文）：恢复后同 key 终值须等于最后提交值。

- WAL 层：`CR-2026-09-06-D4`（commit `c1c22c1d`，2026-09-06）以 `send_gate` 把"分配 LSN→checksum→channel send"串行化，物理序恒 = LSN 序（`group_commit.rs:133-201`）。
- 端到端（本报告新增）：`crates/pks-storage/tests/wal_ordering_e2e_tests.rs` —— 8 线程 × 8 key × 40 轮并发交错 UPDATE，不 save 直接重开回放，断言每 key 终值 == WAL 文件中该 key **最大 LSN** 条目的值。5/5 绿（每次 2560 次并发交错更新）。
- 时间线澄清：backend_wal.rs 的 D2 注释（"已登记未修"，9-26 写入 `50bfddce`）描述的是已被同日 D4 修复关闭的旧状态，注释与决策文档 §三 双双过时。已就地勘误源码注释（存量 WAL 文件仍可能含倒置帧，回放告警保留）。
- 测试方法论坑（值得记）：判据 ground truth 不能在写侧读全局 `wal_current_lsn()`——多线程下存在观测竞态（他线程写入插队，把别人的 LSN 记到自己头上，首版测试因此误报）。正确做法是从 WAL 文件自导出 key→max_lsn 映射。

## 2. 热区写重定向：三臂基准

场景：20,000 行**全冷区**表（save→reopen 后热区空），5,000 次单行 UPDATE（轮转 key）。

| 臂 | 路径 | 耗时 | 吞吐 |
|:---|:---|---:|---:|
| A | 产品 `update_with_txn__shell`（WAL fsync + 热区改 + PAX `update_row` 原地改） | 82.4s | **61 ops/s** |
| B | 重定向原型（get 合并 → 整行直写 bitcask 热区，零 PAX 触碰，零 WAL） | 15.1ms | **330,734 ops/s** |
| C | 重定向 + 每 op 同步 WAL 记账（公平持久化对照） | 70.1s | **71 ops/s** |

测试：`crates/pks-storage/tests/hot_redirect_bench_tests.rs`（bitcask_diag 为 BATCH-46 测试专用口）。

**定性结论（C≈A 是关键证据）**：UPDATE 瓶颈**不是** PAX `update_row` 的 unfinalize/zone_map，而是**每 op 一次同步 `wal.write()` fsync**。决策文档引用的 `block_query.rs:89`"性能灾难"归因（O(n) unfinalize）在 1024 行块量级上不成立——team 注释里"1-2µs 可接受"的自评反而接近事实。B 的 33 万 ops/s 是纯内存上界（bitcask `SyncPolicy::OnFlush` 异步刷盘）。

**对 §四 成本核算的修正**：热区 Delta+OCC 路线要兑现吞吐，必须同时设计 WAL 记账策略（组提交窗口内异 op 合批、或 bitcask journal 兼任 WAL、或受控 fsync 间隔）——"光重定向不解耦 fsync 就是白干"。这是 5.5 人月估算之外的新增关键设计项，重定向本身的收益已被 B 臂证实可行。

## 3. rotate 合并缺陷：冷旧+热新序列净丢更新

场景（`crates/pks-storage/tests/hot_redirect_diag_tests.rs`，特征断言已钉死）：冷区 key=7（ver=0）→ 重定向写入热区新版本（ver=42）→ save → reopen → `get(7)` 返回 **None**（新版本旧版本两头皆空；全表行数守恒 200 不变）。

根因链（三环叠加）：

1. `drop_duplicate_rows_in_blocks`（BATCH8-8.3 防护，`recluster.rs:114`）判重方向对重定向场景相反：key 已在 key_index → 软删**新**行。该防护的设计意图是"上轮已旋转旧行的重复搬运"，撞上"冷区旧版+热区新版"时杀错了对象。
2. `insert_block_keys`（`sharded_key_index.rs:181`）无条件覆盖 key_index 条目（软删行的 key 照样注册）→ 旧块行失去索引可达性——这解释了为何 get 返回 None 而非回退旧值。
3. `spawn_hot_region_cleanup` 把热区新版本删掉 → 两头皆空。

产品路径从未踩坑的原因：`update_with_txn__shell` 的热区守卫（bitcask `is_some` 才同步）使冷区 key 的更新从不进 bitcask——rotate 从未见过该序列。**热区写重定向产品化的前置修复项**即此（修 dedup 方向 + key_index 不覆盖软删条目），修复后特征断言测试改判据 `Some(42)` 翻绿。

## 4. 未执行项

- SLT runner 增量汇总落盘：`tests/slt_corpus_runner.rs` 在同事 plan60 G-09 WIP 脏面（多结果集渲染 + 台账修复），按纪律绕行，待其合入后补。
- 表级写锁并发 benchmark：未及执行，待办保持。

## 5. 追加归因（2026-10-03）：单线程 WAL 18.3ms/op 的全账

三臂基准后用户追问"太慢了吧"→ 追测归因（`tests/wal_sync_cost_tests.rs` + `tests/win_timer_granularity_tests.rs`）：

| 测量 | 值 | 结论 |
|:---|---:|:---|
| 裸 append+sync_all（Arm 0） | **0.90 ms/flush**（1117/s） | 磁盘/杀软环境正常，**Defender/文件锁假说不成立** |
| WAL 单线程同步写（Arm 1） | 18.29 ms/op | 慢在 WAL 管线，非 fsync 本身 |
| WAL 8 线程并发（Arm 2） | 2.06 ms/op 均摊（486/s） | 组提交摊薄 9x，机制本身有效 |
| `recv_timeout(1ms)` 实际醒转 | **17.64 ms**（worst 47ms） | **根因**：Windows 内核等待对象被默认定时器粒度（15.6ms）取整 |
| `thread::sleep(1ms)` 对照 | 4.61 ms | Sleep 路径粒度较好，但 channel 等待未沾光 |

**全账**：单线程同步写延迟 ≈ `recv_timeout(1ms)` 取整（~16ms，主循环收到请求前的一次等待）+ 攒批窗口 `collect_batch` 再等满 1ms（此等待同样可能被取整）+ fsync 0.9ms ≈ 18ms，与 Arm 1 实测吻合。

**修复方向（按侵入性排序）**：
1. 进程启动调 `timeBeginPeriod(1)`（Windows）或切换 `recv_timeout` 为"管道字节唤醒"（自砚 pair）——把等待粒度拉回 1ms 级，单线程延迟预期 18→~3ms；
2. 攒批窗口改为"无请求立即 flush"的 adaptive 模式（单请求场景跳过空窗等待）；
3. 业务侧并发写已可摊薄（486/s），单线程极致延迟场景（嵌入式同步写）才需要上面两项。

**对决策文档的再修正**：§四 热区路线的"WAL 记账设计项"比昨天评估的更轻——瓶颈不是 fsync 物理 limit（0.9ms 很健康），是**可修的 Windows 等待粒度问题**，修复面集中在 `group_commit_batch.rs` 的等待原语，不动数据格式。
