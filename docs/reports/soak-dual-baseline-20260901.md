# PKS-DB 双基线浸泡报告（自动提交 24h + 事务面 4h）

> 2026-09-01 凌晨收官。两轮串行接力（不并行），同一 target-probe 构建。
> harness：`tests/soak_tests.rs`（`SOAK_CHURN=1` / `SOAK_TXN=1` 门控）。

## 一、自动提交面（churn）——24h，2026-08-30 23:27 → 08-31 23:27

环境变量：`SOAK_DURATION_SECS=86400 SOAK_BATCH_ROWS=50 SOAK_ROUND_INTERVAL_MS=1200 SOAK_MEM_BUDGET_MB=12288`
日志：`logs/soak_24h_0831.log`（1383 次对账断言，全程零失手，EXIT=0）

| 指标 | 值 |
|---|---|
| 轮次 | 69,121 轮（0.80 op/s 恒定，节奏零漂移） |
| 数据量 | 插 3,456,050 / 删 3,453,550，库存恒 2,500 |
| 内存 | 峰值 7,976MB（< 12,288 预算门 35%），锯齿周期稳定（涨至 ~8GB → GC 回收 ~300MB） |
| 延迟轨迹 | 写 1.2→3.8ms / 删 0.8→**24.2ms** / 改 0.1ms 恒定 / 读 0.1→6.6ms |

### 结论
- **无泄漏**：内存锯齿基线无抬升；库存恒定下残余增长全部归因 `__audit_log` WORM
  （≈0.11MB/轮，69k 轮 ≈7.5GB，与峰值吻合）。
- **慢性病（性能降级，非故障）**：删除/读延迟随审计表变大**线性缓涨**。
  根因：delete 走 `scan_filtered`（grp 非主键路径），读放大随表尺寸增长。
  → 优化立项证据：grp 二级索引 / 审计轮转（内存形态无轮转是设计口径）。

## 二、事务面（txn）——4h，2026-09-01 00:33 → 04:33

环境变量：`SOAK_DURATION_SECS=14400 SOAK_ROUND_INTERVAL_MS=200 SOAK_MEM_BUDGET_MB=8192`
日志：`logs/soak_txn_4h_0901.log`（每 50 轮对账断言，全程零失手，EXIT=0）

| 指标 | 值 |
|---|---|
| 事务生命周期 | 58,763 个（commit 50,369 / rollback 8,394 = 14.3%） |
| saga 多步事务 | 5,876 个（成功 2,938 / 中止 2,938，各半） |
| 内存 | 峰值 7,709MB（< 8,192 预算门），事务上下文/工作集无泄漏迹象 |
| 句柄 | 全程 handles=0 异常（tasklist 采样恒 0，无句柄泄漏） |
| 延迟轨迹 | 事务 1.3→8.8→14.7→23.5ms / 读 0.1→2.9→5.4→9.2ms（随 live 表涨线性） |

### 结论
- **资源生命周期健康**：rollback 路径（8.4k 次）与 saga 中止路径（2.9k 次）高频
  往复后对账零漂移——OCC 工作集丢弃/COMMIT 刷盘/快照归还均无泄漏。
- 延迟缓涨与 churn 面同源（表变大 + 审计累积），无事务专属异常斜率。

## 三、语义发现（调试过程沉淀，比测试本身更有价值）

1. **MCP 面无法做显式事务**：`build_request_v2`（crates/pks-mcp/src/server/tools.rs）
   不透传 `via.transaction_id`，JSON 入口 commit 报 "transaction_id must not be empty"。
   显式事务当前只有 Rust 直连 `db.execute(&DsqpRequest{via,..})` 一条路
   （先例 tests/bug_hunt_boundary_tests.rs:726）。
2. **update 不读事务工作集**：匹配源仅已落盘数据（update.rs `scan_matching_rows`），
   read-your-writes 仅 select 面实现（select.rs `merge_workspace_rows`）——
   同事务"先插后改"匹配不到（NOT_FOUND）。
3. **Vec<DsqpRequest> 批事务无 JSON 入口**：`execute_batch_transaction`
   （pks-executor/src/state.rs:1112）有执行器但 MCP `transact` 只路由 saga/pipeline
   （tools_route.rs route_transact），批事务仅 async 壳导出，未接线。
4. **saga insert 步补偿缺失**：capture 快照只覆盖 update/delete/upsert
   （saga_ops.rs is_write 不含 insert）→ insert 步失败时无快照无用户补偿 →
   空补偿跳过，已顺序落盘的 insert 行残留（KV 不回滚）。
   权威 e2e（dsqp_release_gate_e2e_tests.rs rg_saga_failure）靠显式 compensations
   绕过——自动补偿对 insert 是空的。

以上 4 项均为**产品语义现状**（非本测试引入），已按纪律记录不动主线代码。

## 四、嵌入式内存占用评估（用户质询点）

峰值 ~8GB 对嵌入式数据库**不可接受**，但归因要拆开：

| 组成 | 占用 | 性质 |
|---|---|---|
| 引擎+MCP 常驻基线（空表） | ~752MB（两轮起跑实测一致） | 全 feature 测试构建（datafusion/arrow/tokio 重依赖）；嵌入式裁剪走 feature 按需打包 |
| **`__audit_log` WORM 累积** | **~7.2GB @ 24h（0.11MB/轮）** | **真问题**：内存形态无轮转无上限，每 op 一条线性累积 |
| 业务数据 | 恒定 2500 行（churn 面） | 可忽略 |

结论：**内存占用的大头不是引擎也不是业务数据，是审计日志的无限累积**。
按此斜率 2h 破 1GB、24h 破 7GB——任何长期驻留的嵌入式部署都会被审计吃穿。
注：retention/GC 机制已存在（见 §五 P0 修正），问题是默认关闭 + 粒度按天 +
enabled 开关未接线，而非机制缺失。

## 五、后续 backlog（按优先级）

> **P0 修正（源码核验后）**：retention 机制**已存在**——`AuditConfig.retention_days`
> >0 时启动后台 GC 线程（超期记录归档 WORM 文件后从热表删除，SM3 链不断裂，
> crates/pks-common/src/audit_config.rs:26 / audit_log.rs:691）。所以 P0 不是
> "从零建环形缓冲"，而是三件更小的事：
> ① **默认值改向**：retention_days 默认 0 = 无限留存（audit_config.rs:45），
>    浸泡实测即此形态——评估默认给非零值（如 7 天）或嵌入式档位强制非零；
> ② **enabled 未被消费**：builder.rs:505 只读 retention，不检查
>    `audit_config.enabled`——"关审计"开关实际不生效，需接线；
> ③ **按条数上限**：GC 粒度是"天"，0.11MB/轮的斜率下 1 天就能累积
>    ~2GB+——嵌入式场景需要 `max_entries`（条数上限，超限 FIFO 驱逐）补 day 粒度。

| 优先级 | 项 | 依据 |
|---|---|---|
| **P0** | 审计 retention 接线三件套（默认值/enabled 消费/max_entries 条数上限） | §四：0.11MB/轮无上限累积，2h 破 1GB |
| **P1** | grp 二级索引或审计轮转 → 删/读延迟线性增长 | §一：delete `scan_filtered` 读放大 0.8→24.2ms |
| P2 | 并发事务浸泡（多线程 OCC 冲突/重试/死锁路径） | 当前两轮均单线程串行 |
| P2 | 故障注入浸泡（TTL 僵尸清理、磁盘满、崩溃恢复） | 未覆盖 |
| P3 | 峰谷流量模型（正弦调制 interval，与事务面正交） | 当前恒定压力 |
| 评审 | 语义缺口 4 项逐条产品决策（修复或文档化） | §三 |

### 语义缺口评审分级（按用户可见性）

- **高**：saga insert 补偿缺失——数据残留违反 ACID 直觉，用户无法自行绕过
  （显式 compensations 是框架知识，普通调用方不会写）。
- **中**：update 不读工作集——同事务先插后改报 NOT_FOUND，易引发业务困惑；
  需先定产品语义（取舍 or 缺陷）再决定改 update.rs 还是文档化。
- **低（可文档化）**：MCP 无显式事务、批事务无 JSON 入口——若 MCP 定位为
  轻量查询面，文档标注"显式事务仅 Rust 直连支持"即可作为能力边界。

## 七、P0 修复落地记录（2026-09-01 晨，本文档 backlog 的首轮执行）

| 项 | 改动 | 验证 |
|---|---|---|
| P0-② enabled 接线 | builder.rs + engine_config.rs 双路径消费 `audit_config.enabled`：false → `attach_storage_schema_only`（表建保 schema、writer 不启动，record 走既有纯日志降级） | 单测 `test_attach_schema_only_disables_writer` 绿 |
| P0-③ max_entries | AuditConfig/RetentionConfig 新字段；`retention_from_config` 任一阈值>0 即启 GC；`purge_expired` 超期∪FIFO 超量并集清除（先归档 WORM 再删，SM3 链锚点推进） | 单测 FIFO 驱逐（8→5 恰驱最老 3）/noop/配置解析 3 项全绿 |
| 语义缺口 #1 via 透传 | tools.rs `apply_common_optional_fields` 补 via 填充段（字符串值透传） | e2e `mcp_via_transaction_passthrough_e2e` 绿：JSON 入口 begin/insert/commit/rollback 全链通 |
| （附带）GC 线程挂死 | `start_retention_gc` 单次 `sleep(interval)` 不可中断 → Drop 时 join 等满 interval（默认 1h）；改分段睡（1s 步进查 flag）。pre-existing bug，模块全量跑必挂 | audit_log 模块 14/14 绿（6.76s，修复前必挂） |
| harness 档位 | churn 用例接 `SOAK_AUDIT_MAX_ENTRIES`/`SOAK_AUDIT_ENABLED`/`SOAK_AUDIT_GC_SECS`；builder 新增 `with_audit_config` | 低门限验证档（500 条/30s GC）：GC 触发+WORM 归档 19,550 条+内存 487MB 封顶三证据齐 |

三档 300s 对照（同参数仅审计档不同）：默认无限留存 447MB / max_entries=5000 469MB /
enabled=0 416MB——短档分离度有限（300s 审计只积 ~2700 条未到 5000 门限，且默认 GC
间隔 1h 未轮询）；低门限档已实证驱逐机制生效。**默认值维持 0/无限留存不变**（行为
变更留产品拍板）；长档（24h）分离度验证待夜间窗口。

## 八、局限与流程教训

- 两轮均为恒定压力模型（未做峰谷交替）；事务面为单线程串行（无并发事务交错）。
- 内存形态引擎：磁盘 I/O 不在本口径（bitcask journal 走 delete_on_drop 临时文件）。
- 流程教训：`cargo check` 绿 ≠ test 二进制已重编（不同缓存链）——改 test 后必须
  确认 `Running` 行 exe 时间戳，否则 stale exe 假失败（本次连续踩了 3 次）。
  自动化建议：CI 跑浸泡前 `cargo clean -p pks-db`（只清测试目标包，代价小），
  或脚本校验 exe mtime > 源文件 mtime 再起跑。
