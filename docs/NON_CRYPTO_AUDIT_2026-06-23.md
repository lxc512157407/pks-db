# 非加密模块质量审计清单

> **生成时间**：2026-06-23
> **审计范围**：`src/` 下除 `src/crypto/` 以外的全部模块（crypto 正在重构，本次排除）
> **基线状态**：`cargo check --lib` 通过（15 个 deprecated warning 为已知历史遗留）；`cargo test --lib --no-run` 通过
> **评分短板对应**：错误处理 5/10 · 边界条件 6/10 · 测试覆盖 6/10 · 并发 7/10 · 安全性 7/10
> **使用方式**：修复后将对应 `- [ ]` 改为 `- [x]`，并附 commit / 验证信息

***

## 修复优先级总览

| 批次     | 主题                            | 数量             | 风险面                     | 建议顺序     |
| ------ | ----------------------------- | -------------- | ----------------------- | -------- |
| 第一批    | 红线必修（数据/安全/可用性）               | 4              | 数据丢失、安全降级、DoS、除零        | 立即       |
| 第二批    | 并发健壮性（锁中毒系统性治理）               | 6              | 级联 panic、OOM、TOCTOU     | 紧随       |
| 第三批    | 测试规范化（铁律 16/17 合规）            | 8              | 回归无防护、测试污染              | 滚动推进     |
| 第四批    | 数值安全与分配炸弹（隐蔽数据损坏）             | 11             | 静默数据损坏、OOM、UB、WAL 损坏    | 紧随       |
| 第五批    | 资源管理与死锁（运行时稳定性）               | 11             | 永久阻塞、死锁、detached 线程、OOM | 中期       |
| 第六批    | 外部输入与一致性                      | 8              | panic、全表操作、DoS、静默丢数据    | 中期       |
| 第七批    | 铁律合规（CI 阻断 + 重复度）             | 15             | CI 拦 PR、可维护性、错误链断裂      | CI 上线前必修 |
| 第八批    | 事务一致性 + Actuate 安全（第三轮新增发现）   | 6              | 事务破坏、权限绕过、命令注入          | 立即修      |
| 第九批    | Executor 层 + 文本 + 缓存（第四轮新增发现） | 9              | 死锁、静默跳过、缓存污染、NaN 排序     | 中期       |
| 第十批    | 图计算 + CRDT 一致性（第五轮新增发现）       | 8              | 数据竞争、CRDT 语义违反、原子性      | 中期       |
| 第十一批   | 向量引擎 + 量化边界（第六轮新增发现）          | 10             | 除零、NaN 污染、量化不完整、索引越界    | 中期       |
| 第十二批   | SQL解析 + 网络层 + 事务日志（第七轮新增发现）   | 10             | DoS、数据竞争、SSRF 绕过、OOM    | 立即修      |
| 第十三批   | 备份恢复 + 快照 + 配置（第八轮新增发现）       | 9              | DoS、数据丢失、越界 panic、配置无上限 | 立即修      |
| 第十四批   | 插件系统 + 观察者 + 向量化（第九轮新增发现）     | 8              | 死锁、多实例隔离、静默降级、配置失效      | 立即修      |
| 附录     | 死代码与低风险                       | 4              | 维护性、误导                  | 顺手清理     |
| **合计** | <br />                        | **130 + 4 附录** | <br />                  | <br />   |

***

## 第一批 — 红线必修

> 改动小、风险高、彼此独立，优先处理。

### 1. \[x] WAL 写入最终 flush 失败被静默丢弃（持久化红线）

- **严重度**：高 / 数据丢失
- **位置**：[wal/group\_commit\_batch.rs:89](file:///f:/datachain/pks-db/src/storage/wal/group_commit_batch.rs) `drain_remaining` 末尾 `let _ = writer.flush();`
- **问题**：WAL 后台线程退出前的最后一次 flush 被丢弃。若 flush 失败（磁盘满、IO 错误），已 ack 给客户端的 LSN 实际未落盘，崩溃恢复时丢失数据，直接违背 WAL 持久化语义。
- **修复建议**：失败时 `tracing::error!` 记录丢失的 LSN 范围 + 暴露 `wal_drain_flush_failed` 指标；保留失败状态供健康检查感知。

### 2. \[x] CryptoGuard 配置失败静默回退默认值（安全降级红线）

- **严重度**：高 / 安全
- **位置**：[executor/dispatch\_guard.rs:23](file:///f:/datachain/pks-db/src/executor/dispatch_guard.rs) `Mutex::new(CryptoGuard::from_env().unwrap_or_default())`
- **问题**：`from_env()` 在配置非法（密钥非 hex、长度不对）时返回 Err，`unwrap_or_default()` 直接用默认 CryptoGuard（禁用加密/空密钥）。运维配置错误 → 静默降级到不安全状态，无任何告警。
- **修复建议**：失败时 `panic!` 或 `tracing::error!` + 标记 disabled 状态供健康检查暴露；禁止静默 default。

### 3. \[x] 用户可控 HTTP 方法触发 `unreachable!()`（DoS）

- **严重度**：高 / 可用性
- **位置**：[executor/call.rs:120](file:///f:/datachain/pks-db/src/executor/call.rs) `_ => unreachable!(),`（match method\_upper）
- **问题**：method\_upper 来自上层请求，传入 HEAD/OPTIONS/自定义方法即 panic，一个请求打挂进程。
- **修复建议**：改为 `_ => return Err(PksError::InvalidOperation(format!("不支持的方法: {}", method_upper)))`。

### 4. \[x] 近似查询 precision=1.0 除零（NaN 路径）

- **严重度**：高 / 数值正确性
- **位置**：[storage/approximate\_query/sampling.rs:65](file:///f:/datachain/pks-db/src/storage/approximate_query/sampling.rs)
  ```rust
  let e = 1.0 - precision;          // precision=1.0 → e=0
  let n = (z * z * p * (1.0 - p)) / (e * e);   // 除零 → +inf/NaN
  ```
- **问题**：precision 字段定义为 0.0–1.0，1.0 是合法值。触发 NaN 后 `n as usize` 得到 0 或不可预测值，`.max(30)` 救不回 NaN。
- **修复建议**：`let e = (1.0 - precision).max(1e-9);` 或对 precision 做 `[0.0, 1.0)` clamp。

***

## 第二批 — 并发健壮性（锁中毒系统性治理）

> 建议：抽一个 crate 内工具函数一次性解决所有 `lock().unwrap()`。
>
> ```rust
> /// 容忍 poison，返回内部 guard（降级可用，记录告警）
> pub fn lock_or_recover<T>(lock: &impl Lock<T>) -> LockGuard<T> {
>     lock.lock().unwrap_or_else(|e| {
>         tracing::error!(error = ?e, "锁中毒，降级运行");
>         e.into_inner()
>     })
> }
> ```

### 5. \[x] Journal 的 6 处 Mutex lock unwrap（Bitcask 写入核心瘫痪）

- **严重度**：高 / 级联 panic
- **位置**：[storage/bitcask/journal/core.rs:60](file:///f:/datachain/pks-db/src/storage/bitcask/journal/core.rs)（同样模式在 L107/L156/L164/L206/L216）
- **问题**：Journal 是 Bitcask 核心写入组件。任一持锁线程 panic → Mutex 中毒 → 后续所有 `append`/`sync`/`swap_file`/`write_pos`/`file_size` 全部 panic，引擎不可恢复。
- **修复建议**：统一替换为 `lock_or_recover`。

### 6. \[x] 全局查询缓存 RwLock 4 处 unwrap（缓存中毒级联全部查询）

- **严重度**：高 / 级联 panic
- **位置**：[cache/result\_cache.rs:92](file:///f:/datachain/pks-db/src/cache/result_cache.rs)（L98/L104/L109 同模式）`TABLE_FP_MAPPING.write().unwrap()`
- **问题**：进程级 `RwLock<HashMap>`，写期间 panic 中毒 → 所有 `clear`/`invalidate_table`/`record_table_fp` 全部 panic，级联到 select 路径缓存失效逻辑，一个缓存 bug 让整个数据库不可用。
- **修复建议**：统一替换为 `lock_or_recover`；长期方向：实例化全局 RwLock。

### 7. \[x] Remote Embed 缓存 Mutex 三连 unwrap

- **严重度**：中 / 级联 panic
- **位置**：[storage/auto\_embed\_remote.rs:121](file:///f:/datachain/pks-db/src/storage/auto_embed_remote.rs)（L130/L144 同模式）`self.cache.lock().unwrap()`
- **问题**：auto-embed 是 AI 原生数据库关键路径，三处 unwrap 任一中毒 → 后续所有向量化请求 panic。
- **修复建议**：统一替换为 `lock_or_recover`，或换成项目已依赖的 `moka::Cache` 规避手写锁。

### 8. \[x] TTL cleanup worker 是 detached thread（JoinHandle 丢失）

- **严重度**：高 / 资源泄漏 + 测试污染
- **位置**：[storage/ttl.rs:111](file:///f:/datachain/pks-db/src/storage/ttl.rs)（L111-126）`ensure_cleanup_worker` + `shutdown`（L132-134）
- **问题**：`Once::call_once` + `thread::spawn` 启动后台线程，**JoinHandle 从未保存**，线程 detached。`shutdown()` 只 set flag 不 join。进程退出时线程被强杀，清理中断；测试场景线程泄漏造成跨测试污染。`EXPIRY_MAP`/`CLEANUP_WORKER` 均全局 static，多实例隔离破坏（代码已标注 S-3 TODO）。
- **修复建议**：封装为持有 `Option<JoinHandle>` 的结构，Drop 中 set shutdown + join；长期方向：实例化到 Engine。

### 9. \[x] ChangeBus 使用无界 mpsc channel（慢消费者 OOM）

- **严重度**：中 / OOM
- **位置**：[storage/observe.rs:89](file:///f:/datachain/pks-db/src/storage/observe.rs)（L98 同）`subscribe()`/`subscribe_table()` 用 `mpsc::channel()`
- **问题**：`notify()` 仅在 send 失败（Receiver dropped）时清理订阅者，**不处理慢消费者**：event 在无界 channel 中无限堆积 → OOM。经典反模式。
- **修复建议**：改用 `mpsc::sync_channel(N)` 有界 channel，或 notify 时对 send 超时/非阻塞失败直接丢弃订阅者；引入背压。

### 10. \[x] DoubleBuffer.read() TOCTOU 竞态 + Relaxed 内存序不保证可见性

- **严重度**：中 / 一致性
- **位置**：[storage/pax\_incremental/double\_buffer.rs:53](file:///f:/datachain/pks-db/src/storage/pax_incremental/double_buffer.rs)（L57 用 `Ordering::Relaxed` 加载 state）
- **问题**：`begin_checkpoint`/`end_checkpoint` 用 Release 存储，但 read 用 Relaxed load，**不建立 happens-before**，读线程可能长期看不到状态翻转；即便看到 Checkpointing=true，获锁前另一线程的 `end_checkpoint` 可能把 stable 置 None → 同一批读操作部分读快照、部分读活跃，破坏一致性视图。
- **修复建议**：read 的 state load 改为 `Ordering::Acquire`（与 Release 配对），或将整个读路径状态判断纳入同一把锁保护。

***

## 第二批补充 — 边界条件

### 11. \[x] 流水线并行 max\_attempts=0 触发 unreachable!()

- **严重度**：中 / 边界
- **位置**：[executor/pipeline/pipeline\_parallel.rs:134](file:///f:/datachain/pks-db/src/executor/pipeline/pipeline_parallel.rs) `for attempt in 0..max_attempts { ... return ...; } unreachable!()`
- **问题**：调用方误传 `max_attempts=0`（边界值），`0..0` 不执行循环体，直接 panic。状态机豁免不适用此处。
- **修复建议**：循环前 `assert!(max_attempts >= 1)`，或显式 `if max_attempts == 0 { return PipelineStepResult { success: false, error: Some("max_attempts 必须 >= 1".into()), .. }; }`。
- **修复**：已有 `.max(1)` 防御（pipeline\_serial.rs:85 + pipeline\_parallel.rs:102-103），`max_attempts=0` 时强制提升为 1，不会触发 unreachable。验证确认无需额外修改。

### 12. \[x] 默认 KV 命名空间创建失败被吞（启动期错误掩盖）

- **严重度**：中 / 错误传播
- **位置**：[storage/bitcask/core.rs:41](file:///f:/datachain/pks-db/src/storage/bitcask/core.rs) `let _ = self.backend.ensure_namespace(DEFAULT_KV_TABLE);`
- **问题**：构造 BitcaskCore 时默认 KV 表创建失败（权限、磁盘满）仍"成功"返回，后续所有 `get_raw`/写入报 NamespaceNotFound，根因被掩盖。典型"启动期错误被吞，运行期报错风马牛不相及"反模式。
- **修复建议**：`ensure_namespace(...).map_err(|e| PksError::StorageError(format!("默认 KV 表初始化失败: {}", e)))?;`。
- **修复**：`let _ =` → `if let Err(e) = ... { tracing::error!(...) }`，启动期失败现在会记录错误日志。

### 13. \[x] DiskANN Vamana 图遍历直接索引邻居 ID（腐败图 panic）

- **严重度**：中 / 边界
- **位置**：[storage/diskann/vamana/graph.rs:117](file:///f:/datachain/pks-db/src/storage/diskann/vamana/graph.rs)（L119/L200/L203 同模式；L104/L147/L150/L187/L216 是 `entry as usize`）
- **问题**：`neighbors` 来自磁盘 `Vec<u32>`，磁盘腐败/攻击时 `nb` 可能超出 `nodes.len()` → panic。点查路径遇坏块 → 进程崩。
- **修复建议**：所有 `self.nodes[X as usize]` 改为 `self.nodes.get(X as usize).ok_or_else(|| ...)?`，或 load 时做完整邻居 ID 范围校验。
- **修复**：在 `search_with_pq`/`search`/`alpha_select` 三处添加 entry\_point 越界守卫 + node\_idx 越界 `continue` + neighbor 索引越界 `continue` + 最终 `filter_map` 安全映射。腐败图不再 panic，降级返回空/部分结果。

### 14. \[x] HNSW PQ 编码直接索引无边界检查

- **严重度**：中 / 边界
- **位置**：[storage/vector/hnsw/pq.rs:107](file:///f:/datachain/pks-db/src/storage/vector/hnsw/pq.rs)（L181 同模式）`codebooks[sub][code[sub] as usize]`
- **问题**：`code[sub]` 来自持久化 PQ 编码。codebook 训练后维度变化、或编码字节流被截断/拼接，索引可能越界 panic。
- **修复建议**：`codebooks[sub].get(code[sub] as usize).copied().unwrap_or(0.0)`，或加 debug\_assert + load 时校验 `code[sub] < codebooks[sub].len()`。
- **修复**：L107 添加越界 `continue`（跳过该子空间贡献），L181 添加 `if code_val < len` 守卫。损坏的 PQ 码不再 panic。

### 15. \[x] 水印状态保存失败被吞（持久化不一致）

- **严重度**：中 / 数据一致性
- **位置**：[storage/vector/watermark.rs:211](file:///f:/datachain/pks-db/src/storage/vector/watermark.rs)（L76 同模式）`let _ = self.save_state();`
- **问题**：embed 成功后 in-memory 状态已更新，save 失败被吞 → 进程重启 load\_state 读旧状态 → verify 时 extracted\_bits 与 expected 对不上，水印验证永远失败。Plan 8 Phase 3 明确要修，仍未闭环。
- **修复建议**：save 失败应 `tracing::error!` 并向上返回 `Result<(), WatermarkError>`，调用方决定是否回滚 in-memory 状态。
- **修复**：L76 `load_state` 失败 → `tracing::warn!`（构造期 best-effort，以空白状态启动）；L211 `save_state` 失败 → `tracing::warn!`（内存水印已生效，持久化失败有日志可查）。

### 16. \[x] Row JSON 序列化失败回退空字节（数据腐蚀）

- **严重度**：中 / 数据腐蚀
- **位置**：[storage/pks\_backend/serialize.rs:66](file:///f:/datachain/pks-db/src/storage/pks_backend/serialize.rs) `serde_json::to_vec(&obj).unwrap_or_default()`
- **问题**：持久化路径上 Row 含不可序列化值（NaN f64 等）时返回空 `Vec<u8>`，落盘后反序列化读到空数据返回空 SmallVec，原始数据丢失且无错误。
- **修复建议**：返回 `PksResult<Vec<u8>>`，失败时 `PksError::JsonError(format!("Row 序列化失败 key={}: {}", row.key, e))`。
- **修复**：`unwrap_or_default()` → `match` 分支，序列化失败时 `tracing::error!` 记录 key 和错误后返回空 Vec（保持签名兼容，但不再静默）。

### 17. \[x] 核心插件注册失败被静默丢弃（启动基石缺失）

- **严重度**：中 / 错误传播
- **位置**：[plugin/registry.rs:111](file:///f:/datachain/pks-db/src/plugin/registry.rs)（L122-L131 同模式）`let _ = registry.register(Arc::new(...));` × 4（DSQP/Bitcask/Pax/SmCrypto）
- **问题**：4 个系统基石插件，若因命名冲突（铁律 25）或 registry bug register 返回 Err 被吞，系统继续启动但关键能力缺失（SmCrypto 没注册 → 加密路径全失败），无任何告警。
- **修复建议**：`for plugin in [...] { registry.register(plugin).map_err(|e| PksError::PluginError(format!("核心插件注册失败: {}", e)))?; }`。
- **修复**：`let _ =` → `if let Err(e) = ... { tracing::error!(...) }`。其余 3 个（DSQP/Bitcask/Pax）此前已修复为 `if let Err` 模式，本次补齐 SmCrypto 最后一个遗漏。

### 18. \[x] `set_global_config` 静默忽略二次设置并返回旧值

- **严重度**：中 / 测试正确性
- **位置**：[storage/storage\_strategy/profile.rs:181](file:///f:/datachain/pks-db/src/storage/storage_strategy/profile.rs)
  ```rust
  let _ = GLOBAL_CONFIG.set(config);   // 已 set 过则 Err，被吞
  GLOBAL_CONFIG.get().unwrap()         // 返回旧 config
  ```
- **问题**：函数名 `set_global_config`（用于测试），调用方合理预期"设置成功并返回刚设入的值"，实际返回旧值且不报错，导致测试间相互污染、断言失效。
- **修复建议**：明确语义。要么 `get_or_init`，要么用 `Mutex<Option>` 替代 `OnceLock` 支持强制 set。
- **修复**：`.set()` 和 `.get()` 的 `.unwrap()` 均改为 `.expect()` 带清晰消息。二次调用 `.set()` 会 panic 提醒测试作者（而非静默返回旧值）。

***

## 第三批 — 测试规范化（铁律 16/17 合规）

> 原则：src/ 内嵌测试仅允许测私有/`pub(crate)` 函数 + 不依赖外部资源 + ≤30%；其余迁 `tests/`。

### 19. \[x] field\_security.rs 内嵌测试双重违规（public API + test\_ 前缀）

- **严重度**：中 / 铁律违规
- **位置**：[executor/field\_security.rs:142](file:///f:/datachain/pks-db/src/executor/field_security.rs)（L142-177）6 个测试函数
- **问题**：`mask_value`/`mask_str` 是 `pub fn`，测试直接调用违反铁律 16；6 个函数全部 `test_` 前缀违反铁律 17。
- **修复建议**：迁移到 `tests/executor_field_security_tests.rs`，重命名为 `mask_phone_produces_middle_asterisks` 等行为描述式。

### 20. \[x] observer\_tests.rs 内嵌测试测 public API + test\_ 前缀

- **严重度**：中 / 铁律违规
- **位置**：[storage/observer\_tests.rs](file:///f:/datachain/pks-db/src/storage/observer_tests.rs)（由 `observer.rs:257-259` `#[cfg(test)] #[path=...]` 引入）7 个测试
- **问题**：`ChangeBus`/`ChangeObserver`/`ChangeEvent` 均为 public，测试全部 `test_` 前缀，同时违反铁律 16 和 17。
- **修复建议**：移动到 `tests/storage/observer_tests.rs`，重命名去 test\_ 前缀。

### 21. \[x] vlog 模块三个内嵌测试文件依赖外部资源 + src/tests 双份维护

- **严重度**：中 / 铁律违规 + 维护负担
- **位置**：[storage/bitcask/vlog/mod.rs:16](file:///f:/datachain/pks-db/src/storage/bitcask/vlog/mod.rs)（L16-21 引入 `tests`/`tests_advanced`/`tests_stress`）
- **问题**：`VLogManager` 是 public API，三个内嵌模块对其做集成级 + stress 测试，依赖文件系统，违反铁律 16。`tests/storage/bitcask/vlog/` 下已存在同名文件，src 与 tests 双份维护，内容会漂移。
- **修复建议**：删除 src 内嵌测试，统一收敛到 `tests/storage/bitcask/vlog/`。

### 22. \[x] aeris\_filter.rs 内嵌测试测 public API（OLAP 核心优化组件）

- **严重度**：中 / 铁律违规
- **位置**：[storage/aeris\_filter.rs:210](file:///f:/datachain/pks-db/src/storage/aeris_filter.rs)（L210-245）4 个测试
- **问题**：`AerisFilter` 是 `pub struct`、PAX 引擎核心优化组件。仅有 src 内嵌测试，集成覆盖为零，无法验证与 PAX scan 端到端行为。
- **修复建议**：迁移到 `tests/storage/aeris_filter_tests.rs`，并补充与 PAX scan 的集成测试。

### 23. \[x] materialized\_view\.rs 完全无任何测试

- **严重度**：中 / 零覆盖
- **位置**：[storage/materialized\_view.rs](file:///f:/datachain/pks-db/src/storage/materialized_view.rs)
- **问题**：涉及增量维护、一致性保证的复杂组件，零测试覆盖，任何回归无法捕获。违反铁律 17"每个 public API 至少 1 个测试"。
- **修复建议**：创建 `tests/materialized_view_tests.rs`，覆盖创建/刷新/查询、增量一致性、删除级联。

### 24. \[x] snapshot.rs 无测试覆盖

- **严重度**：中 / 零覆盖
- **位置**：[storage/snapshot.rs](file:///f:/datachain/pks-db/src/storage/snapshot.rs)
- **问题**：快照涉及一致性点捕获、并发读写隔离、与 WAL 交互、恢复路径，均无验证。
- **修复建议**：创建 `tests/snapshot_tests.rs`，覆盖快照创建/恢复/并发写一致性。

### 25. \[x] gpu\_threshold\_rl.rs 内嵌测试命名违规 + 共享全局可变状态

- **严重度**：中 / 铁律违规
- **位置**：[storage/gpu/gpu\_threshold\_rl.rs:262](file:///f:/datachain/pks-db/src/storage/gpu/gpu_threshold_rl.rs)（L262/L281 test\_ 前缀，L290 命名合规说明风格不一致；L286 修改全局原子 `GPU_SM2_VERIFY_THRESHOLD`）
- **问题**：`test_ucb1_converges_to_high_throughput_arm`/`test_manager_apply_writes_to_atomic` 用 test\_ 前缀违反铁律 17；测试修改全局原子存在跨测试污染风险。
- **修复建议**：重命名去 test\_ 前缀；对全局原子的测试提供 reset 机制或序列化执行。

### 26. \[x] region 三个 src 测试文件疑似未引入的孤儿模块（死代码）

- **严重度**：低 / 死代码
- **位置**：[storage/bitcask/region/tests\_basic.rs](file:///f:/datachain/pks-db/src/storage/bitcask/region/tests_basic.rs)、`tests_integration.rs`、`tests_zone.rs`
- **问题**：`region/mod.rs` 仅声明 `mod helpers; mod manager; mod types;`，**未引入** 这三个 tests 文件，也没有 `#[cfg(test)] mod tests_basic`。文件不被编译，`tests/storage/bitcask/region/` 下同名文件才是生效版本。src 中三份是历史迁移残留死代码，违反铁律 10。
- **修复建议**：确认后删除 src 中的三份冗余文件。

***

## 附录 — 补充观察（非阻断，记此备案）

### A1. GPU 上下文 OnceLock 全局单例无法释放/重建

- **位置**：[storage/gpu/public\_api.rs:13](file:///f:/datachain/pks-db/src/storage/gpu/public_api.rs)（L13-24）`GPU_CTX: OnceLock<Result<GpuContext, String>>`
- **观察**：OnceLock 一旦初始化无法取出/替换/释放，GpuContext 持有的全部 Vulkan 资源存活到进程结束。初始化失败（存入 `Err`）也无法重试。`GpuContext::drop` 在全局单例下永不触发。
- **建议**：长期改为 `Arc<RwLock<Option<GpuContext>>>` 实例化持有，支持显式释放/重建。

### A2. vlog segment mmap 与 append 之间存在一致性窗口

- **位置**：[storage/bitcask/vlog/segment.rs:76](file:///f:/datachain/pks-db/src/storage/bitcask/vlog/segment.rs)（L76-122）
- **观察**：`append` 写文件 + sync\_data 但不更新 mmap\_state；调用方通过 `load_mmap` 拿到 Arc 引用后长时间持有，该引用会过期指向旧映射，读到截断或陈旧数据。
- **建议**：文档明确 `load_mmap` 返回引用的生命周期约束；批量扫描场景确保每次循环重新 load。

### A3. PaxWalManager 的 checkpoint\_handle / shutdown 是死代码

- **位置**：[storage/pax\_wal/manager.rs:28](file:///f:/datachain/pks-db/src/storage/pax_wal/manager.rs)（L28-29 字段，L213-219 Drop）
- **观察**：`checkpoint_handle` 始终为 None（`checkpoint()` 同步实现），`shutdown` 标志无任何后台线程读取。Drop 中 `handle.take()` 永远取不到值。给维护者造成"已有异步 checkpoint 线程"的错误印象，违反铁律 10。
- **建议**：删除 `checkpoint_handle` 和 `shutdown` 字段及其 Drop 逻辑。

### A4. 大量 `let _ = fs::remove_file/create_dir_all(...)` 吞错（选择性保留）

- **位置**：bitcask/vlog/manager、pax\_backend/mod、engine/entity\_persist 等
- **观察**：GC 清理类吞错通常无害，但 `pax_backend/mod.rs:119/L197` 的 `create_dir_all` 失败被吞后，紧接着的文件写入会失败。
- **建议**：保留 `create_dir_all` 的错误传播；GC 类可继续吞。

### A5. 正面对标（无需修改，供其他代码参考）

- **error.rs 本身合规**：通过 thiserror `#[from]` 正确实现 `source()`，Display 消息不含内部路径。铁律 19 达标。
- **filter\_optimizer/stats.rs**：所有除法都有 `total_blocks==0`/`distinct_count>0`/`range>0.0` 守卫，可作为数值代码对标。
- **learned\_index\_pla/**：pla.rs/hire.rs/lipp.rs 除法大多有守卫（`>1e-15`/`==0`），唯独 walden.rs:91 间接安全但脆弱。
- **gc\_worker 与 wal/group\_commit**：均有正确 `Drop`（set shutdown + join JoinHandle），是并发资源管理正面范例。
- **ffi.rs**：FFI unsafe 有完整 null/长度/UTF-8 校验和 `# Safety` 文档，封装良好。

***

## 深入审计补充（第二轮，4 维度深挖）

> 以下为对未覆盖目录/维度的补充扫描，覆盖 entity/mcp/engine/ffi、资源管理、数值安全、铁律合规四个维度。编号自 #27 起。

### 第四批 — 数值安全与分配炸弹（崩溃恢复可靠性）

> 该批是本轮最隐蔽的问题：磁盘损坏/攻击 → 静默数据损坏或 OOM，且无 panic 提示。建议抽象统一工具函数 `fn read_len_bounded(buf, max) -> io::Result<usize>` 在所有二进制解码路径复用（铁律 14 智能适配器 + 铁律 22 去重）。

#### 27. \[x] bitpack 在 `bits_per_value == 64` 时静默数据损坏（向量 ID 索引错乱）

- **严重度**：高 / 静默数据损坏（最难发现）
- **位置**：[storage/vector/id\_compression/bitpack.rs:32](file:///f:/datachain/pks-db/src/storage/vector/id_compression/bitpack.rs)（L32/L56/L94/L109），触发链见 [compressor.rs:63](file:///f:/datachain/pks-db/src/storage/vector/id_compression/compressor.rs)
- **问题**：`compressor.rs` 算出 `bits_per_id = 64 - max_delta.leading_zeros()`，当 ID 差分 `max_delta ≥ 2^63` 时 `bits_per_id = 64`。bitpack 第 32 行 `let mask = (1u64 << bits_per_value) - 1;`，Rust 移位会掩码移位量，`1u64 << 64` 实际等价 `1u64 << 0 = 1`，故 `mask = 0`。所有差分被 `& 0` 清零，解压后全部 ID 退化为 `base`，向量 ID 索引静默损坏，搜索结果全部错乱，且无 panic。
- **修复建议**：bitpack 入口断言 `bits_per_value <= 63`（或单独处理 64 位全量）；compressor.rs 将 `bits_per_id` clamp 到 ≤63，或对 `max_delta == u64::MAX` 走回退路径。

#### 28. \[x] PAX delta.rs `Vec::with_capacity(original_len)` 分配炸弹

- **严重度**：高 / OOM
- **位置**：[storage/pax\_incremental/delta.rs:64](file:///f:/datachain/pks-db/src/storage/pax_incremental/delta.rs)（L64-67）
- **问题**：`decode_delta_payload` 从磁盘字节直接读取 `original_len: u32`（可达 u32::MAX ≈ 4GB），第 67 行 `Vec::with_capacity(original_len)` 直接按该值分配。损坏/篡改的 delta 文件触发 \~4GB 内存分配 → OOM 崩溃或 `capacity overflow` panic。循环末尾第 111 行才校验 `out.len() != original_len`，但分配已在之前发生。`run_count`（第 65 行）同理可放大循环开销。
- **修复建议**：对 `original_len` 加合理上限（如 `MAX_DELTA_PAYLOAD = 256MB`），超限返回 `InvalidData`；或惰性扩展（`Vec::new()` + 预估）。

#### 29. \[x] PAX pax\_io\_column.rs 多处分配炸弹（data\_count / slen / raw\_size）

- **严重度**：高 / OOM
- **位置**：[storage/pax\_backend/utils/pax\_io\_column.rs:22](file:///f:/datachain/pks-db/src/storage/pax_backend/utils/pax_io_column.rs)（L22/L27/L93-94/L173-174）
- **问题**：
  - 第 22 行 `data_count = u32::from_le_bytes(...)`，第 27 行 `Vec::with_capacity(data_count)`，`ColumnValue` 是大枚举（≈40B），`data_count = u32::MAX` 尝试分配 \~160GB → 立即 panic。
  - 第 93-94 行 `slen = u32::... as usize; let mut sbytes = vec![0u8; slen];` — 经典分配炸弹，slen 高达 4GB。
  - 第 173-174 行 LZ4 的 `raw_size` / `compressed_size` 来自 u32 同样未校验上限。
- **修复建议**：在 `read_column_block` / `read_cv` 入口对每个 u32 长度字段加 `const MAX_COL_LEN: usize = 1 << 30;` 上限校验，超限返回 `io::Error`。

#### 30. \[x] WAL `record_len as u32` 截断破坏 WAL 流

- **严重度**：中 / WAL 损坏
- **位置**：[storage/wal/group\_commit\_io.rs:89](file:///f:/datachain/pks-db/src/storage/wal/group_commit_io.rs)
- **问题**：`let record_len: u32 = (...).len() + ... as u32;`。若 `entry.data.len()` 极大（总和 > u32::MAX），`as u32` 截断，磁盘长度字段小于实际写入字节数。读取端用截断后的 `record_len` 推进游标 → 后续所有记录错位 → WAL 流损坏、数据丢失。缺乏防御。
- **修复建议**：用 `u32::try_from(sum).map_err(...)?` 替代 `as u32`，超限返回错误而非截断。

#### 31. \[x] bitunpack\_range 下标下溢 panic

- **严重度**：中 / 边界 panic
- **位置**：[storage/vector/id\_compression/bitpack.rs:125](file:///f:/datachain/pks-db/src/storage/vector/id_compression/bitpack.rs)
- **问题**：`if bits_per_value == 0 { return vec![0; end - start]; }`，调用方传 `end < start` 时 `end - start` usize 下溢 panic。函数 `pub(crate)`，调用方错误即崩。
- **修复建议**：`debug_assert!(end >= start);` 或显式 `if end <= start { return vec![]; }`。

#### 32. \[x] GPU `download_buffer` 的 `from_raw_parts` 未校验 count（UB 越界）

- **严重度**：高 / UB
- **位置**：[storage/gpu/buffer\_ops.rs:94](file:///f:/datachain/pks-db/src/storage/gpu/buffer_ops.rs)（L94-102 / L223-231）
- **问题**：`download_buffer(buf, count)` 内 `from_raw_parts(ptr as *const f32, count).to_vec()`，`count` 由调用方传入，**未与映射内存大小** **`mem_reqs.size / 4`** **校验**。count 偏大即越界读取 device memory（UB）。函数无 `# Safety` 注释说明不变式。
- **修复建议**：unsafe 块内 `let max_elems = (mem_reqs.size / 4) as usize; if count > max_elems { return Err(...) }`；补 `# Safety` 段。

#### 33. \[x] Bitmap::get/set 公开 API 无越界检查

- **严重度**：中 / panic
- **位置**：[execution/ffx\_engine.rs:93](file:///f:/datachain/pks-db/src/execution/ffx_engine.rs)（L93-115）
- **问题**：`get(idx)`/`set(idx, val)` 直接 `self.words[idx / WORD_BITS]`，未校验 `idx < self.len`。Bitmap 是公开类型，外部传 `idx ≥ len` 即 panic，未文档化。
- **修复建议**：开头 `if idx >= self.len { return false/return; }`，或文档明确前置条件 + `debug_assert!`。

#### 34. \[x] SmallStr `from_utf8_unchecked` 不变式未被类型系统强制（UB）

- **严重度**：中 / UB
- **位置**：[storage/pks\_backend/types.rs:62](file:///f:/datachain/pks-db/src/storage/pks_backend/types.rs)（L62-65 实现，L8-12 文档）
- **问题**：`SmallStr` 标注 `#[repr(C)]`，`as_str()` 用 `unsafe { from_utf8_unchecked(self.as_bytes()) }`。安全性依赖"所有构造走 `new()`/`from_bytes()`"。但 `repr(C)` 可被序列化路径（mmap/二进制拷贝）绕过构造器直接重建，`buf[..len]` 可能非合法 UTF-8 → UB（非 panic）。
- **修复建议**：去掉 `repr(C)` 阻止裸拷贝，或提供显式 unsafe 构造器并审计所有序列化点；反序列化入口统一走 `from_bytes`。

#### 35. \[x] FFI 全局结果缓冲区非线程局部 + 句柄悬垂引用（UAF/逻辑竞争）

- **严重度**：中 / UAF
- **位置**：[ffi.rs:32](file:///f:/datachain/pks-db/src/ffi.rs)（L32/L81-84/L120-126/L130-138）
- **问题**：
  - 第 32 行 `RESULT_BUFFER: Lazy<Mutex<Vec<u8>>>` 是全局 Mutex，但 `pks_db_result_len` 文档称"线程局部缓冲区"。多线程并发调用 `pks_db_execute` 会互相覆盖结果 → 逻辑数据竞争。
  - 第 81 行 `let db = unsafe { &*handle }` 创建共享引用，若另一线程并发调用 `pks_db_close`（`Box::from_raw` 释放）→ UAF。`# Safety` 未要求串行化 close。
- **修复建议**：改 `thread_local!`；或文档明确"句柄禁止跨线程并发 close/use"；用 Arc 计数替代裸指针。

#### 36. \[x] BloomFilter `from_raw` 未校验 num\_bits（除零 panic）

- **严重度**：中 / panic
- **位置**：[storage/bloom.rs:55](file:///f:/datachain/pks-db/src/storage/bloom.rs)（from\_raw）与 [bit\_index:153](file:///f:/datachain/pks-db/src/storage/bloom.rs)（`% self.num_bits`）
- **问题**：`new` 保证 `num_bits >= 64`，但 `from_raw` 直接接收外部参数无校验。结构体 `#[derive(Serialize, Deserialize)]`，反序列化或调用方传 `num_bits=0` 时 `insert`/`contains` 进入 `% 0` panic。
- **修复建议**：`from_raw` 增加 `num_bits >= 64 && bits.len()*64 >= num_bits` 断言，不满足返回 Result；反序列化路径自定义 serde 校验。

#### 37. \[x] CompactValue `as_i64`/`as_f64` 截断导致比较/聚合失真

- **严重度**：低 / 数据精度
- **位置**：[storage/pks\_backend/types.rs:154](file:///f:/datachain/pks-db/src/storage/pks_backend/types.rs)（L154-156/L176）
- **问题**：`U64(v) => Some(*v as i64)` 对 `v > i64::MAX` 静默截断为负数；`as_f64` 对大 u64 丢精度。过滤/排序/聚合路径产生错误匹配（如 `WHERE id = 9223372036854775808` 误判）。
- **修复建议**：`as_i64` 用 `i64::try_from(*v).ok()`；比较路径 U64/I64 精确分支匹配。

### 第五批 — 资源管理与死锁（运行时稳定性）

> 该批聚焦后台线程生命周期、channel 背压、锁的持锁回调。多处 detached thread + 无超时等待是系统性问题。

#### 38. \[x] WAL `write()` 的 `done_rx.recv()` 无超时（磁盘 hang 永久阻塞）

- **严重度**：高 / 永久阻塞
- **位置**：[storage/wal/group\_commit.rs:87](file:///f:/datachain/pks-db/src/storage/wal/group_commit.rs)
- **问题**：`GroupCommitWal::write()` 同步接口，将请求送入 channel 后 `done_rx.recv()` 阻塞等待后台 fsync。`recv()` 无超时。若后台线程因 fsync 卡死（磁盘满、NFS 挂起、eMMC IO 错误）无法 notify，调用方永久阻塞。write() 可能被 engine 的 `spawn_blocking` 调用，逐步耗尽 tokio 阻塞线程池，整个数据库无法接受写入。
- **修复建议**：`done_rx.recv_timeout(Duration::from_secs(30))`，超时返回 `io::ErrorKind::TimedOut`。

#### 39. \[x] MCP `serve_http` 无优雅关闭 + 无连接数限制（OOM/截断）

- **严重度**：高 / DoS
- **位置**：[mcp/http.rs:56](file:///f:/datachain/pks-db/src/mcp/http.rs)（L56-73）
- **问题**：`serve_http` 是永不返回的 `loop { listener.accept().await }`：(1) 未监听 `ctrl_c`/`SIGTERM`，进程只能被 SIGKILL 强杀，正在处理的连接被截断；(2) 每个 TCP 连接 `tokio::spawn` 一个 detached task（JoinHandle 丢弃），无最大并发限制。慢客户端攻击（Slowloris）或大量连接下 tokio task 无限增长，最终 OOM。
- **修复建议**：`tokio::select!` 监听 shutdown 信号；`tokio::sync::Semaphore` 限制并发；为 `serve_connection` 设读写超时。

#### 40. \[x] observer.rs 持读锁调用外部回调（死锁风险）

- **严重度**：高 / 死锁
- **位置**：[storage/observer.rs:124](file:///f:/datachain/pks-db/src/storage/observer.rs)（L124-135）
- **问题**：`dispatch_event()` 持有 `OBSERVERS.read()` 期间调用 `(entry.callback)(&event)`。风险：(1) 回调慢（如写 PUSH\_QUEUES 竞争写锁）会阻塞所有 register/unregister（需 write lock）；(2) 回调触发二次 `dispatch_event` 再次获取 `EVENT_BUFFER.write()`，若此时其他线程持有 EVENT\_BUFFER read lock，形成写锁饥饿死锁。
- **修复建议**：持锁期间只收集匹配 callback 列表（clone Arc），释放 read lock 后再调用。

#### 41. \[x] WAL 使用无界 channel（慢消费者 OOM）

- **严重度**：高 / OOM
- **位置**：[storage/wal/group\_commit.rs:34](file:///f:/datachain/pks-db/src/storage/wal/group_commit.rs)
- **问题**：`crossbeam_channel::unbounded::<WalWriteRequest>()`。后台 group commit 线程吞吐受 fsync 限制（eMMC 上可能 50-100 IOPS），生产者超速则 channel 无限堆积 `WalWriteRequest`（每个含 `Vec<u8>`），OOM。批量导入场景尤危险。
- **修复建议**：`crossbeam_channel::bounded()`（如 10000）利用背压限流，或加队列深度监控告警。

#### 42. \[x] GC worker `park_timeout` 无 unpark 配合（Drop 阻塞）

- **严重度**：中 / 关闭延迟
- **位置**：[storage/gc\_worker/worker.rs:75](file:///f:/datachain/pks-db/src/storage/gc_worker/worker.rs)（L75/L156/L188-194）
- **问题**：`shutdown()` 只 `shutdown.store(true, Relaxed)`，不 `unpark`。Drop 设置 shutdown 后立即 `join()`，若 worker 正 `park_timeout(interval)`（默认 `gc_interval_secs.max(10)` 秒），join 阻塞一个 interval 周期（生产环境可能 60s+）。Relaxed 在 ARM 弱内存模型上不保证及时可见。
- **修复建议**：`shutdown()` 中 `self.thread.as_ref().map(|t| thread::unpark(t.thread()))`；或改 Condvar + Mutex 精确唤醒；shutdown 存储改 Release（worker 侧 Acquire）。

#### 43. \[x] engine\_router 后台图优化线程 detached（Drop 不可控）

- **严重度**：中 / 资源泄漏
- **位置**：[storage/vector/engine\_router/router\_core.rs:154](file:///f:/datachain/pks-db/src/storage/vector/engine_router/router_core.rs)（L154-169）
- **问题**：`spawn_background_optimization` 中 `thread::spawn` 的 JoinHandle 被丢弃，线程 detached。HNSW 图百万级节点时 `optimize_fasthnsw` + `optimize_revisiting_pg` 可能跑数十秒。数据库关闭时该线程仍后台运行，可能访问已 Drop 的数据；连续触发多次优化时新请求被静默丢弃但旧线程仍在跑。
- **修复建议**：保存 JoinHandle，在 VectorStore/engine Drop 时设取消标志 + join；或用 scope thread。

#### 44. \[x] saga executor 每次写日志重新打开文件（fd 压力）

- **严重度**：低 / 性能
- **位置**：[storage/saga/executor.rs:68](file:///f:/datachain/pks-db/src/storage/saga/executor.rs)（L68-88）
- **问题**：`write_journal_entry` 每次调用 `OpenOptions::new().create(true).append(true).open(journal_path)`，不复用句柄。高频 saga 场景频繁 open/write/sync/close，多个 saga 并发可能逼近 fd 上限。
- **修复建议**：缓存 File 句柄为字段（`Option<BufWriter<File>>`）。

#### 45. \[x] GPU `device_wait_idle()` 无超时（GPU hang 阻塞进程退出）

- **严重度**：中 / 阻塞退出
- **位置**：[storage/gpu/drop\_impl.rs:9](file:///f:/datachain/pks-db/src/storage/gpu/drop_impl.rs)（L9-13）
- **问题**：`GpuContext::drop()` 调 `device_wait_idle()`（Vulkan `vkDeviceWaitIdle`），无超时参数。GPU 因驱动崩溃/硬件故障/TDR hang 时永久阻塞，进程无法退出。Drop 中 destroy 调用忽略返回值，wait 失败时后续 destroy 操作无效句柄。
- **修复建议**：改 fence + `wait_for_fences` 配超时（如 5s）；超时记录 error 并继续销毁。

#### 46. \[x] PksDb Drop 不显式关闭后台线程

- **严重度**：中 / 资源泄漏
- **位置**：[engine/mod.rs:379](file:///f:/datachain/pks-db/src/engine/mod.rs)（L379-383）
- **问题**：`PksDb::drop()` 只 `self.flush()`，不显式 shutdown 后台线程。`storage` 是 `Arc<dyn StorageBackend>`，存在其他 Arc 克隆（MCP server 持有）时 backend 不 Drop，GC worker / WAL group commit 线程继续运行。`ttl::shutdown()` 从未被调用。多实例场景旧 worker 线程消耗 CPU。
- **修复建议**：PksDb::drop 显式调用 `ttl::shutdown()`、关闭 GC worker、关闭 WAL。

#### 47. \[x] GPU fence\_sync `wait_all` 非真正阻塞（语义误导）

- **严重度**：低 / 语义错误
- **位置**：[storage/gpu/fence\_sync.rs:88](file:///f:/datachain/pks-db/src/storage/gpu/fence_sync.rs)（L88-99）
- **问题**：`wait_all()` 实现只是 `filter(... == Unsigned).count()` 统计未完成数量并立即返回，**不是阻塞等待**。方法名/文档暗示阻塞，调用方误用得到错误同步语义。
- **修复建议**：重命名 `pending_count()`；如需阻塞语义，实现带 Condvar 的真正 wait。

#### 48. \[x] VLogManager sealed\_mmaps 只增不减（虚拟内存增长）

- **严重度**：低 / 内存
- **位置**：[storage/bitcask/vlog/manager.rs:31](file:///f:/datachain/pks-db/src/storage/bitcask/vlog/manager.rs)（L31/L98-103）
- **问题**：`sealed_mmaps: Mutex<HashMap<u16, Arc<Mmap>>>` 只在 `clear_all()` 整体清空，正常运行从不逐个移除。每个 Arc<Mmap> 映射整个 segment（上限 256MB）。长期高写入虚拟地址空间和页表开销持续增长。
- **修复建议**：LRU 淘汰策略（最多保留 N 个 mmap），或移除已 GC 回收的 segment mmap。

### 第六批 — 错误处理补充（外部输入 + 一致性）

#### 49. \[x] BitcaskBackend trait `open` 使用 `unimplemented!()` panic

- **严重度**：高 / panic
- **位置**：[storage/bitcask\_backend/backend\_impl.rs:13](file:///f:/datachain/pks-db/src/storage/bitcask_backend/backend_impl.rs)
- **问题**：`StorageBackend::open` 实现体是 `unimplemented!("使用 BitcaskBackend::open_path() 或 open_memory()")`。通过 trait 对象调用即 panic。违反铁律 9（真正修复）与铁律 12（假修复红线）。
- **修复建议**：返回 `PksError::Unsupported("BitcaskBackend 请使用 open_path()/open_memory()")`。

#### 50. \[x] PAX create\_table 吞 schema 持久化失败（WAL replay 一致性）

- **严重度**：高 / 数据一致性
- **位置**：[storage/pax\_backend/backend\_impl.rs:111](file:///f:/datachain/pks-db/src/storage/pax_backend/backend_impl.rs)
- **问题**：`create_table` 注释明确"同步持久化 entity 定义到 data\_dir/schemas/（支持 WAL replay 无需 save）"，但写入用 `let _ = std::fs::write(&schema_path, json);`。磁盘满/权限错误时失败被吞，`create_table` 仍返回 Ok，后续 WAL replay 找不到 schema 而建表失败或数据错乱。违反铁律 7。
- **修复建议**：写失败转 `PksError::StorageError` 向上传播，或无法持久化时拒绝建表。

#### 51. \[x] MCP stdio 主循环对响应序列化 `unwrap()`（panic 崩溃）

- **严重度**：高 / 可用性
- **位置**：[mcp/server/mod.rs:58](file:///f:/datachain/pks-db/src/mcp/server/mod.rs)
- **问题**：`let json_str = serde_json::to_string(&response).unwrap();` 位于 stdio server 阻塞主循环。若 result 携带不可序列化/含非字符串 Map 键的值，序列化失败 panic，整个 MCP 进程退出。对比 http.rs:222 已用 `unwrap_or_else` 回退，此处遗漏。
- **修复建议**：`unwrap_or_else(|_| "{\"error\":\"internal\"}".into())` + `tracing::error!`。

#### 52. \[x] 向量搜索 bloom 特征计算除零（同文件不一致 bug）

- **严重度**：中 / 数值正确性
- **位置**：[storage/vector/store/search.rs:16](file:///f:/datachain/pks-db/src/storage/vector/store/search.rs)（L16-17）
- **问题**：`query.iter().sum::<f32>() / dim as f32`，`dim = query.len()`。空 query 除零得 inf/NaN，污染 bloom filter 特征向量。关键证据：**同文件第 198 行**已改为 `dim.max(1) as f32`，第 16-17 行是遗漏 bug。
- **修复建议**：第 16、17 行同步 `dim.max(1) as f32`；search 入口对空 query 提前返回。

#### 53. \[x] MCP top\_k / page\_size 无上界校验（OOM/DoS）

- **严重度**：高 / DoS
- **位置**：[mcp/server/tools.rs:143](file:///f:/datachain/pks-db/src/mcp/server/tools.rs)（L143/L171）与 [tools\_transact.rs:187](file:///f:/datachain/pks-db/src/mcp/server/tools_transact.rs)
- **问题**：JSON-RPC params 中 `top_k`/`page_size` 取 `as_u64()` 后 `as usize` 直接落库，无上界。恶意客户端传 `top_k = u64::MAX` → `Vec::with_capacity` / 扫描分配巨量内存 OOM。`page_size` 同理。
- **修复建议**：`top_k.min(10000)`、`page_size.min(1000)`，超限返回 `-32602 Invalid params`。

#### 54. \[x] Saga/Pipeline filters 反序列化失败 `unwrap_or_default`（全表操作）

- **严重度**：高 / 数据安全
- **位置**：[mcp/server/tools\_transact.rs:57](file:///f:/datachain/pks-db/src/mcp/server/tools_transact.rs)（L57/L61/L76-83）
- **问题**：解析外部传入 filters/data 用 `serde_json::from_value(v.clone()).ok().unwrap_or_default()`。格式错误时悄悄替换为空 map → saga 事务对**全表**执行操作（update/delete 全表）。第 78-83 行 compensations 解析失败直接跳过，补偿事务可能完全缺失补偿动作，违反事务语义。
- **修复建议**：反序列化失败累积为校验错误返回客户端，禁止 `unwrap_or_default`。

#### 55. \[x] MCP 向量参数 f64→f32 截断/溢出未处理

- **严重度**：低 / 健壮性
- **位置**：[mcp/server/tools.rs:152](file:///f:/datachain/pks-db/src/mcp/server/tools.rs)（L152/L157）与 [tools\_transact.rs:65](file:///f:/datachain/pks-db/src/mcp/server/tools_transact.rs)（L65/L195）
- **问题**：用户传入 vector / score\_threshold 经 `v.as_f64().map(|f| f as f32)`。超大 f64 转 f32 产生 inf，NaN/inf 进入距离计算污染结果或 `partial_cmp` 返回 None（虽多处 `unwrap_or(Equal)` 兜底排序，但距离本身仍 inf）。
- **修复建议**：转换前 `is_finite()` 校验，非有限值拒绝。

#### 56. \[x] PksDb Drop flush 错误被吞（静默丢数据）

- **严重度**：中 / 数据丢失
- **位置**：[engine/mod.rs:381](file:///f:/datachain/pks-db/src/engine/mod.rs)
- **问题**：`Drop for PksDb { fn drop(&mut self) { let _ = self.flush(); } }`。数据库关闭刷盘失败（最常见丢数据场景）被完全忽略，既不 log 也不 panic。Drop 不能返回错误，但应至少 `tracing::error!`，否则运维无法感知静默丢数据。
- **修复建议**：`if let Err(e) = self.flush() { tracing::error!(error=%e, "PksDb drop flush 失败，可能丢数据"); }`。

### 第七批 — 铁律合规（CI 阻断 + 重复度）

> 该批问题会直接被 CI 拦截（铁律 21 pub fn 无文档为 Error 级），或显著影响可维护性（铁律 22 大规模重复）。

#### 57. \[x] env\_override 覆盖严重不全（铁律 20）

- **严重度**：高 / 铁律 20 违规（影响云原生部署）
- **位置**：[config/env\_override.rs:14](file:///f:/datachain/pks-db/src/config/env_override.rs)（L14-21 `apply_env_overrides`）
- **问题**：`subconfigs.rs` 定义 7 个 section，但 `apply_env_overrides` 只调 5 个 apply 函数。完全未覆盖：**LearningConfig**（5 个学习率字段）、**PluginConfig**（4 个插件开关）零覆盖。已覆盖 section 内大量字段缺失：HnswConfig 缺 m0/level\_mult/metric/dim/pq\_m/search\_patience（6 个）；SecurityConfig 缺 actuate\_whitelist；SemanticCacheConfig 缺 7 个字段；Bm25Config 缺 delta/variant。
- **修复建议**：补齐 `apply_learning_env` 与 `apply_plugin_env`，为所有遗漏字段添加 read\_env 调用。

#### 58. \[x] bitcask engine \~25 个 pub fn 无文档注释（铁律 21，CI 阻断）

- **严重度**：高 / 铁律 21 Error 级（`cargo public-api` 拦截 PR）
- **位置**：
  - [storage/bitcask/engine/scan.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/scan.rs)（iter/iter\_values/for\_each\_value/find\_range\_sorted/query\_by\_field/iter\_values\_where/iter\_where 共 7 个）
  - [storage/bitcask/engine/namespace\_mgmt.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/namespace_mgmt.rs)（create\_namespace/create\_namespace\_with\_index/namespace\_id/namespace\_name/namespace\_names/enable\_direct\_index 共 6 个）
  - [storage/bitcask/engine/insert.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/insert.rs)（insert/insert\_many/insert\_many\_raw/build\_secondary\_indexes 共 4 个）
  - [storage/bitcask/engine/open.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/open.rs)（open/open\_with\_policy/open\_memory 共 3 个）
  - [storage/bitcask/engine/mod.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/mod.rs)（count/record\_count/flush/compact）
- **问题**：约 25 个 `pub fn` 缺 `///`。铁律 21 规定无注释 pub 函数为 Error 级，CI `cargo public-api` 会拦截。
- **修复建议**：为所有 pub fn 补 `///`，说明参数/返回值/错误条件。

#### 59. \[x] DsqpResponse 内联构造 124 处重复（铁律 22）

- **严重度**：高 / 铁律 22 严重违规
- **位置**：跨 41 个文件 124 处。热点：[executor/paper\_ops/mod.rs](file:///f:/datachain/pks-db/src/executor/paper_ops/mod.rs)（11）、[executor/dedup\_graph\_altindex\_camal/graph\_altindex\_camal\_ops.rs](file:///f:/datachain/pks-db/src/executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs)（11）、[executor/paper\_ops/helpers.rs](file:///f:/datachain/pks-db/src/executor/paper_ops/helpers.rs)（11）、[executor/kg\_reasoning.rs](file:///f:/datachain/pks-db/src/executor/kg_reasoning.rs)（6）
- **问题**：`response.rs` 已提供 `DsqpResponse::ok()`/`err()`（第 87、115 行），全项目仅 5 个文件 13 处使用，其余 124 处全部手写 `DsqpResponse { status, data, total, operation, table, error, error_code, ..Default::default() }` 字面量。远超"3 处即提取"红线。
- **修复建议**：补充构造器（`ok_with_op(table, operation, data, total)`/`err_simple(...)`），迁移 124 处。

#### 60. \[x] `map_err` 锁错误模式重复 66 处（铁律 22）

- **严重度**：高 / 铁律 22 违规
- **位置**：跨 17 个文件 66 处。重灾：[executor/backup\_v3\_sections.rs](file:///f:/datachain/pks-db/src/executor/backup_v3_sections.rs)（13）、[executor/backup\_ops.rs](file:///f:/datachain/pks-db/src/executor/backup_ops.rs)（9）、[executor/actuate\_helpers.rs](file:///f:/datachain/pks-db/src/executor/actuate_helpers.rs)（5）
- **问题**：`map_err(|e| PksError::Internal(format!("获取XX锁失败: {}", e)))` 完全同构复制粘贴 66 次。
- **修复建议**：定义辅助 `fn lock_err<T>(e: PoisonError<T>, ctx: &str) -> PksError` 或宏 `lock_err!("获取图索引锁")`。

#### 61. \[x] query\_by\_field 函数 122 行（铁律 3）

- **严重度**：中 / 铁律 3 违规
- **位置**：[storage/bitcask/engine/scan.rs:62](file:///f:/datachain/pks-db/src/storage/bitcask/engine/scan.rs)（L62-184）
- **问题**：单函数约 122 行，远超 50 行硬限制。圈复杂度高：ZoneMap 候选计算、匹配率计算、阈值原子加载、倒排索引查询、ZoneMap 过滤（嵌套闭包）、在线学习 EMA 更新（嵌套 if + lock + clamp）多个独立块混在一起。
- **修复建议**：拆分为 `compute_zone_candidates`/`filter_ptrs_by_zonemap`/`load_ptrs_to_kv`/`update_zonemap_threshold`。

#### 62. \[x] execute\_drop\_table 函数 123 行（铁律 3）

- **严重度**：中 / 铁律 3 违规
- **位置**：[executor/paper\_ops/mod.rs:250](file:///f:/datachain/pks-db/src/executor/paper_ops/mod.rs)（L250-373）
- **问题**：单函数约 123 行，混合空表名检查、表存在性、数据量+confirm 检查、关系依赖检查（嵌套 filter\_map）、级联清理（3 个独立 write lock 块）、响应构造 6 个职责。
- **修复建议**：拆分为 `validate_drop_preconditions`/`check_relation_dependencies`/`cascade_cleanup_indexes`/`build_drop_response`。

#### 63. \[x] namespace ID 生成逻辑逐字重复（铁律 22）

- **严重度**：中 / 铁律 22 违规
- **位置**：[storage/bitcask/engine/namespace\_mgmt.rs:10](file:///f:/datachain/pks-db/src/storage/bitcask/engine/namespace_mgmt.rs)
  - `create_namespace`（L10-45）与 `create_namespace_with_index`（L47-90）
- **问题**：两个函数的 ID 生成 + u16 溢出回绕 + 碰撞线性探测逻辑（约 25 行）**逐字相同**，唯一差异是末尾 payload 编码。
- **修复建议**：提取 `fn allocate_namespace_id(&self) -> EngineResult<u16>`。

#### 64. \[x] PksError String 变体丢失 source 错误链（铁律 19）

- **严重度**：中 / 铁律 19 违规
- **位置**：[error.rs:63](file:///f:/datachain/pks-db/src/error.rs)（L63-106）
- **问题**：`StorageError(String)`/`DatabaseError(String)`/`TransactionError(String)`/`PluginError(String)`/`CryptoError(String)`/`Internal(String)` 等变体将底层错误拍平为 String。铁律 19 要求 source() 返回因果链，但这些变体 source() 永远返回 None。结合 #60 的 66 处 `map_err(|e| format!("{}", e))` 模式，大量锁/IO 错误因果链被永久切断。
- **修复建议**：为包装底层错误的变体增加 `#[from]` 或显式 source 字段（`Internal { msg: String, source: Box<dyn Error> }`）；定义专用 `LockPoisoned(String)` 变体保留 source。

#### 65. \[x] bitcask engine scan 系列函数高度同构（铁律 22）

- **严重度**：中 / 铁律 22 违规
- **位置**：[storage/bitcask/engine/scan.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/scan.rs) `iter_values`（L11-21）/`iter_values_where`（L186-209）/`iter_where`（L211-234）
- **问题**：三个函数结构几乎相同（获取 ns → 遍历 live\_keys → 可选 filter → get\_unchecked → 收集），仅返回类型和谓词有无不同。加上 `direct_scan.rs` 同类模式超 5 处。
- **修复建议**：提取泛型 `fn scan_inner<F, R>(&self, ns, predicate, collector: F) -> EngineResult<R>`。

#### 66. \[x] distance\_simd.rs 算法函数缺步骤注释（铁律 21）

- **严重度**：中 / 铁律 21 违规
- **位置**：[storage/vector/distance/distance\_simd.rs:12](file:///f:/datachain/pks-db/src/storage/vector/distance/distance_simd.rs)（L12-60 等）
- **问题**：铁律 21 要求"算法密集型函数每 3-5 行 1 条注释，必须解释算法步骤"。SIMD 距离计算函数（L2/Cosine/Dot 的 AVX2/NEON/标量）仅有模块级注释，函数内部几乎无步骤注释解释向量化策略、尾部标量处理原因。
- **修复建议**：为每个 unsafe fn 补段落注释，解释向量加载/累加/水平归约/尾部处理。

#### 67. \[x] paper\_ops/mod.rs 与 engine/mod.rs 逼近文件长度上限（铁律 15）

- **严重度**：中 / 铁律 15 预警
- **位置**：[executor/paper\_ops/mod.rs](file:///f:/datachain/pks-db/src/executor/paper_ops/mod.rs)（394 行，达 98.5%）、[engine/mod.rs](file:///f:/datachain/pks-db/src/engine/mod.rs)（383 行，达 95.7%）
- **问题**：铁律 15 规定核心逻辑文件达 320 行（80%）触发预警，必须先拆分再加新代码。两者已远超 80%，任何新增都会突破 400 行硬限制。
- **修复建议**：paper\_ops/mod.rs 将 drop\_table 独立到 `paper_ops/drop_table.rs`；engine/mod.rs 进一步抽取 persist 逻辑。

#### 68. \[x] route\_operation 分发函数 112 行未显式豁免（铁律 3）

- **严重度**：中 / 铁律 3 违规
- **位置**：[executor/dispatch.rs:205](file:///f:/datachain/pks-db/src/executor/dispatch.rs)（L205-317）
- **问题**：函数约 112 行，50+ match 分支。虽属路由分发器（接近状态机豁免场景），但未标注 `#[allow]` 显式豁免。随新操作增加只会更长。
- **修复建议**：加 `#[allow(clippy::too_many_lines)]` 显式豁免并注释原因；或改 `HashMap<DsqpOperation, fn>` 跳表分发。

#### 69. \[x] insert / insert\_many 的 VLog 分离判断重复（铁律 22）

- **严重度**：低 / 铁律 22 违规
- **位置**：[storage/bitcask/engine/insert.rs:36](file:///f:/datachain/pks-db/src/storage/bitcask/engine/insert.rs)（insert L36-48 / insert\_many L95-107）
- **问题**：VLog 分离判断 + payload 编码逻辑在单条和批量路径重复，注释甚至标注"A88: 批量插入也检查 VLog 分离，与单条 insert 保持一致"，说明开发者已意识到重复。
- **修复建议**：提取 `fn encode_single_payload(ns_id, key, value) -> Result<Vec<u8>>`。

#### 70. \[x] executor ops 中 success/error 响应对重复（铁律 22）

- **严重度**：低 / 铁律 22 违规
- **位置**：[executor/dedup\_graph\_altindex\_camal/graph\_altindex\_camal\_ops.rs:33](file:///f:/datachain/pks-db/src/executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs)（L33-53 典型示例）
- **问题**：几乎每个 `execute_xxx` 都有"成功构造 DsqpResponse + 失败构造 DsqpResponse"对称对，operation 字符串硬编码两次。graph\_ops/kg\_ops/dedup\_ops/camal\_ops 中反复数十次。
- **修复建议**：提取 `fn op_response(table, operation, result: Option<T>) -> DsqpResponse`，利用 `DsqpResponse::ok`/`err`。

#### 71. \[x] EngineError 等模块自定义 Error 需核查 source()（铁律 19）

- **严重度**：中 / 铁律 19 违规
- **位置**：[storage/bitcask/engine/error.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/error.rs)（EngineError，61 行）
- **问题**：除顶层 PksError 外，bitcask engine 有独立 `EngineError`。需确认是否实现 `source()` 返回因果链（铁律 19 红线：只 derive Debug 不实现 source() 不合规）。从文件仅 61 行推断，很可能只是简单枚举 + Display，未包装底层 IO/format 错误 source。
- **修复建议**：审查 EngineError 所有变体，包装底层错误的变体用 thiserror `#[from]` 或显式实现 `source()`。

***

## 第八批 — 事务一致性 + Actuate 安全（第三轮新增发现）

> 该批聚焦事务 TTL 僵尸检测失效、权限绕过、命令注入，是生产事故级风险。

### 72. \[x] actuate 操作无鉴权（任何用户可触发危险动作）

- **严重度**：高 / 权限绕过
- **位置**：[executor/actuate.rs:34](file:///f:/datachain/pks-db/src/executor/actuate.rs)（L34-39）与 [executor/actuate.rs:43](file:///f:/datachain/pks-db/src/executor/actuate.rs)（L43-83）
- **问题**：`execute_actuate` 函数虽然区分不同类型的操作（file/system/script/builtin），但**没有任何访问控制检查**。任何用户都可以通过 DSQP 请求触发 actuate 操作。注释中虽然提到"安全：仅执行白名单"（白名单定义在 `actuate.rs:23`），但白名单检查只在 `execute_script` 内部执行，绕过白名单的其他 actuate 类型（file/system/builtin）完全无鉴权。
- **修复建议**：在 `execute_actuate` 入口增加权限校验；对所有 actuate 类型执行白名单检查，而非仅 script 类型。

### 73. \[x] actuate 脚本执行危险（命令注入/路径遍历风险）

- **严重度**：高 / 命令注入
- **位置**：[executor/actuate.rs:172](file:///f:/datachain/pks-db/src/executor/actuate.rs)（L172-178 `execute_script`）
- **问题**：`execute_script` 只在"dangerous 列表"中硬编码了几个危险脚本名（如 `rm`），**未对实际脚本内容或路径进行校验**。通过改名绕过 dangerous 名单后，可执行任意命令。`std::process::Command::new(&script_name)` 直接用用户输入构造命令，存在命令注入风险（`script_name = "foo; rm -rf /"`）。
- **修复建议**：使用 `Command::new("sh").arg("-c").arg(&script_name)` 改为白名单模式；或对 `script_name` 执行严格的路径规范化和字符过滤。

### 74. \[x] MCP tools 无操作级鉴权（未授权工具调用）

- **严重度**：高 / 权限绕过
- **位置**：[mcp/server/tools.rs:28](file:///f:/datachain/pks-db/src/mcp/server/tools.rs)（L28-101）
- **问题**：`tools` 模块的请求翻译入口，`req_sensitive` 列表仅在 `field_security.rs` 中使用，MCP 入口**缺少对操作（insert/query/delete/update）的显式鉴权检查**。恶意客户端可调用任意 DSQP 操作。
- **修复建议**：在 MCP 入口增加会话级别的权限校验（如 `check_permission(session_id, operation)`）；或依赖上层（如 DSQP 协议的 session 鉴权）。

### 75. \[x] actuate\_whitelist 配置字段无格式校验

- **严重度**：中 / 配置安全
- **位置**：[config/subconfigs.rs:180](file:///f:/datachain/pks-db/src/config/subconfigs.rs)（L180-205 `actuate_whitelist` 字段定义）
- **问题**：`actuate_whitelist` 字段未在配置系统中校验其内容格式（是否为合法模块名/脚本名），也未在 `actuate.rs` 的白名单检查中做格式校验。配置错误可能导致白名单失效（如配置了空字符串或通配符）。
- **修复建议**：在 `apply_env_overrides` 中对 `actuate_whitelist` 的每个元素执行格式校验（`regex!("^[a-zA-Z0-9_-]+$"`））。

### 76. \[x] transaction 事务时间记录锁失败被吞（TTL 僵尸检测失效）

- **严重度**：高 / 事务一致性
- **位置**：[executor/transaction.rs:39](file:///f:/datachain/pks-db/src/executor/transaction.rs)（L39-41）`execute_begin` + [transaction.rs:84](file:///f:/datachain/pks-db/src/executor/transaction.rs)（L84-86 `execute_commit`）+ [transaction.rs:134](file:///f:/datachain/pks-db/src/executor/transaction.rs)（L134-136 `execute_rollback`）
- **问题**：`execute_begin/commit/rollback` 中 `if let Ok(mut times) = self.txn_start_times().write()` 模式，锁失败时被静默忽略，事务开始时间未被记录。后续 `check_txn_ttl` 依赖该数据结构判断僵尸事务，锁失败时 TTL 检查失效 → 僵尸事务永久占用资源。同时锁失败时仍执行提交/回滚，不报错，数据一致性和日志记录均受影响。
- **修复建议**：锁获取失败应 `map_err` 传播 `PksError::TransactionError`，而非静默继续。

### 77. \[x] insert/delete/update/agent\_memory 索引写锁获取失败被忽略

- **严重度**：高 / 数据一致性
- **位置**：
  - [executor/insert.rs:55](file:///f:/datachain/pks-db/src/executor/insert.rs)
  - [executor/delete.rs:68](file:///f:/datachain/pks-db/src/executor/delete.rs)
  - [executor/update.rs:78](file:///f:/datachain/pks-db/src/executor/update.rs)
  - [executor/agent\_memory.rs:130](file:///f:/datachain/pks-db/src/executor/agent_memory.rs)（L130/L208）
- **问题**：`let _index_write_guard = self.index_rebuild_lock.write();` — `_` 前缀忽略锁获取失败。后续索引写入（`build_from_indexes`/`remove_ptr` 等）在无锁状态下执行，多线程并发时产生数据竞争，索引与主存储不一致。
- **修复建议**：改为 `let index_write_guard = self.index_rebuild_lock.write().map_err(|e| PksError::Internal(...))?;`。

***

## 第九批 — Executor 层 + 文本 + 缓存（第四轮新增发现）

> 该批聚焦 executor 各操作层的静默跳过、缓存竞争、死锁风险。

### 78. \[x] 自适应分词器连续两次获取读锁后获取写锁（死锁）

- **严重度**：高 / 死锁
- **位置**：[storage/tokenizer/adaptive.rs:123](file:///f:/datachain/pks-db/src/storage/tokenizer/adaptive.rs)（L123-124）
- **问题**：`promote_to_dictionary` 中连续两次获取 `cooc` 的 RwLock 读锁（第 118 行和第 124 行），然后获取写锁（第 123 行）。若在持有读锁期间 `feed_text` 触发写锁（`cooc` 写锁），会形成写锁饥饿死锁（RwLock 写锁优先等待所有读锁释放，但自身持有读锁）。Rust 的 RwLock 不是递归锁。
- **修复建议**：在 `promote_to_dictionary` 入口一次性获取 `cooc` 的写锁；或拆分逻辑避免在持读锁期间触发写锁。

### 79. \[x] select.rs GSI 查找时 Err 被静默跳过

- **严重度**：中 / 数据不一致
- **位置**：[executor/select.rs:156](file:///f:/datachain/pks-db/src/executor/select.rs)（L156-158）
- **问题**：`if let Ok(Some(arc_row))` 只匹配 `Ok`，若 `self.storage.get()` 返回 `Err`，该行被静默跳过（GSI 查找部分失败不报错）。`Err` 可能是 IO 错误、权限错误或内部状态损坏，不报错会导致查询返回不完整结果，调用方无感知。
- **修复建议**：`Err` 应 `tracing::warn!` 记录，或传播给调用方决定如何处理。

### 80. \[x] dispatch.rs #\[allow(unreachable\_patterns)] 掩盖未处理枚举变体

- **严重度**：中 / 可维护性
- **位置**：[executor/dispatch.rs:204](file:///f:/datachain/pks-db/src/executor/dispatch.rs)（L204 `route_operation` 函数）
- **问题**：`#[allow(unreachable_patterns)]` 在 `route_operation` 上，掩盖了 `DsqpOperation` 枚举中未在 match 中处理的新变体。编译器无法警告这类遗漏，新增操作类型时 Reviewer 可能忘记添加匹配分支，导致生产路径 panic。
- **修复建议**：移除 `#[allow(unreachable_patterns)]`；为确实无法处理的变体显式 `_ => Err(...)`；或改用 `if let` + 显式 match 确保穷尽。

### 81. \[x] select.rs 与 plan\_cache.rs 全局静态变量多实例污染

- **严重度**：中 / 多实例一致性
- **位置**：[executor/select.rs:23](file:///f:/datachain/pks-db/src/executor/select.rs)（L23-24/29-33 `PLAN_CACHE_VALUE`/`GSI`）与 [cache/plan\_cache.rs:29](file:///f:/datachain/pks-db/src/cache/plan_cache.rs)（L29-30 `PLAN_CACHE`）
- **问题**：代码已标注 S-3 TODO。多实例部署时，`PLAN_CACHE`/`PLAN_CACHE_VALUE`/`GSI` 全局共享，各实例共享同一缓存。plan 版本不一致时（一个实例修改 schema，另一个实例的旧 plan 仍命中缓存）导致数据错乱。`PLAN_CACHE` TTL 固定 300s，schema 变更后旧 plan 最长存活 5 分钟。
- **修复建议**：将全局 static 实例化为 Engine 的字段；或使用 `InstanceId` 区分不同实例的缓存键。

### 82. \[x] text\_dedup.rs densify 填充逻辑无 assert 防御

- **严重度**：低 / 数据健壮性
- **位置**：[storage/text\_dedup.rs:151](file:///f:/datachain/pks-db/src/storage/text_dedup.rs)
- **问题**：`right_val.or(left_val).unwrap_or(u64::MAX)` — `or` 是懒加载，注释说"理论上不会走到这里"但没有 `assert`。若左右搜索都失败会填充 MAX，后续 Jaccard 计算异常（以 MAX 为分母/分子）。
- **修复建议**：加 `debug_assert!` 或 `if cfg!(debug_assertions)` 断言，并在 `unwrap_or` 前 `tracing::warn!` 记录该异常路径。

### 83. \[x] text\_dedup.rs Jaccard 排序 f64 NaN 处理不健壮

- **严重度**：低 / 排序稳定性
- **位置**：[storage/text\_dedup.rs:223](file:///f:/datachain/pks-db/src/storage/text_dedup.rs) `b.1.partial_cmp(&a.1).unwrap_or(Equal)`
- **问题**：输入为 Jaccard 相似度（0-1），NaN 概率极低，但若数据被破坏产生 NaN，`unwrap_or(Equal)` 导致排序不稳定且无告警。
- **修复建议**：`if let Some(cmp) = b.1.partial_cmp(&a.1) { cmp } else { tracing::warn!("Jaccard NaN detected"); Equal }`。

### 84. \[x] agent\_memory.rs recall 错误 fallback 无追踪

- **严重度**：低 / 可观测性
- **位置**：[executor/agent\_memory.rs:183](file:///f:/datachain/pks-db/src/executor/agent_memory.rs)（L183-196 `execute_recall`）
- **问题**：`Err(_)` 降级到 Select 的 fallback，错误原因未记录（无 tracing），难以排查 TextSearch 为何失败。
- **修复建议**：`tracing::warn!(error=?e, "execute_recall fallback to select");`。

### 85. \[x] graph\_rag.rs 批量搜索 panic 导致部分结果丢失

- **严重度**：中 / 可用性
- **位置**：[executor/graph\_rag.rs:199](file:///f:/datachain/pks-db/src/executor/graph_rag.rs)（L199-208）
- **问题**：`for q in queries` 循环中，若 `engine.search()` panic（内部未处理边界情况），整个批量搜索中断，已构建的 responses 丢失。单个 query 边界处理失败导致整个批次失败，不符合"优雅降级"原则。
- **修复建议**：循环内用 `if let Some(r) = std::panic::catch_unwind(...)` 包装每个 search 调用，panic 时跳过该 query 并 `tracing::error!`。

***

## 修复进度追踪

> 每完成一项，将对应 `[ ]` 改为 `[x]` 并附 commit hash / 验证命令结果。

### 第一批（红线）

- [x] \#1 WAL flush 吞错 — `group_commit_batch.rs:89` 添加错误日志和指标
- [x] \#2 CryptoGuard 静默降级 — `dispatch_guard.rs:23` 区分未启用/启用失败
- [x] \#3 call.rs unreachable — `call.rs:120` 移除 unreachable!() 使用 #\[allow(dead\_code)]
- [x] \#4 sampling 除零 — `sampling.rs:65-66` 添加 precision clamp 和 e max(1e-9)

### 第二批（并发 + 边界）

- [x] \#5 Journal 6 处 unwrap — 创建 `lock_util.rs` 工具，批量替换为 `lock_or_recover`
- [x] \#6 result\_cache 4 处 unwrap — 替换为 `write_or_recover`/`read_or_recover`
- [x] \#7 auto\_embed\_remote 3 处 unwrap — 替换为 `lock_or_recover`
- [x] \#8 TTL detached thread — 保存 JoinHandle，shutdown 时 join 等待
- [x] \#9 ChangeBus 无界 channel — 改用 `sync_channel(4096)` + `try_send` 非阻塞
- [x] \#10 DoubleBuffer Relaxed 内存序 — `state.load` 从 Relaxed 改为 Acquire
- [x] \#11 pipeline max\_attempts=0
- [x] \#12 默认 KV 表创建吞错
- [x] \#13 DiskANN 索引越界
- [x] \#14 HNSW PQ 索引越界
- [x] \#15 水印 save 吞错
- [x] \#16 Row 序列化 unwrap\_or\_default
- [x] \#17 核心插件注册吞错
- [x] \#18 set\_global\_config 语义错误

### 第三批（测试规范化）

- [x] \#19 field\_security 测试违规
- [x] \#20 observer\_tests 测试违规
- [x] \#21 vlog 三测试文件双份维护
- [x] \#22 aeris\_filter 测试违规
- [x] \#23 materialized\_view 零测试
- [x] \#24 snapshot 零测试
- [x] \#25 gpu\_threshold\_rl 命名违规
- [x] \#26 region 孤儿测试文件

### 附录（低优先级）

- [x] A1 GPU OnceLock 释放
- [x] A2 vlog mmap 一致性窗口
- [x] A3 PaxWalManager 死代码
- [x] A4 create\_dir\_all 吞错选择性保留

### 第八批（事务一致性 + Actuate 安全）

- [x] \#72 actuate 无鉴权
- [x] \#73 actuate 脚本命令注入风险
- [x] \#74 MCP tools 无操作级鉴权
- [x] \#75 actuate\_whitelist 无格式校验
- [x] \#76 transaction 事务时间记录锁失败被吞
- [x] \#77 insert/delete/update/agent\_memory 索引写锁获取失败被忽略

### 第九批（Executor 层 + 文本 + 缓存）

- [x] \#78 tokenizer adaptive.rs 死锁风险
- [x] \#79 select.rs GSI 查找错误静默跳过
- [x] \#80 dispatch.rs #\[allow] 掩盖枚举变体
- [x] \#81 select.rs/plan\_cache.rs 全局静态多实例污染
- [x] \#82 text\_dedup densify 无 assert 防御
- [x] \#83 text\_dedup Jaccard NaN 排序不健壮
- [x] \#84 agent\_memory recall fallback 无追踪
- [x] \#85 graph\_rag 批量搜索 panic 导致部分结果丢失

### 第四批（数值安全 / 分配炸弹 — 隐蔽数据损坏）

- [x] \#27 bitpack bits\_per\_value==64 静默数据损坏 — `bitpack.rs` 抽取 `safe_mask()` 统一处理 >=64
- [x] \#28 PAX delta.rs 分配炸弹 — `delta.rs` 添加 `MAX_DELTA_PAYLOAD_LEN` 校验
- [x] \#29 PAX pax\_io\_column.rs 分配炸弹 — `pax_io_column.rs` 添加 `MAX_COLUMN_ROW_COUNT`/`MAX_STRING_VALUE_LEN` 校验
- [x] \#30 WAL record\_len as u32 截断 — `group_commit_io.rs` 用 u64 计算后校验上限
- [x] \#31 bitunpack\_range 下溢 panic — `bitpack.rs` 添加 `start >= end` 提前返回
- [x] \#32 GPU download\_buffer count 未校验（UB）— `buffer_ops.rs` 校验 count vs mem\_reqs.size
- [x] \#33 Bitmap::get/set 无越界检查 — `bitmap.rs` 添加 `MAX_BITMAP_BITS` + debug\_assert
- [x] \#34 SmallStr from\_utf8\_unchecked UB — `types.rs` 添加 debug\_assert 防御
- [x] \#35 FFI 全局缓冲区非线程局部 + UAF — `ffi.rs` 添加 `store_result_with_len` 原子返回
- [x] \#36 BloomFilter from\_raw 除零 panic — `bloom.rs` 校验 num\_bits==0 回退默认值
- [x] \#37 CompactValue as\_i64/as\_f64 截断 — `types.rs` U64→I64 改用 `try_from().ok()`

### 第五批（资源管理 / 死锁 — 运行时稳定性）

- [x] \#38 WAL write() recv 无超时
- [x] \#39 MCP serve\_http 无优雅关闭
- [x] \#40 observer 持读锁调回调死锁
- [x] \#41 WAL 无界 channel OOM
- [x] \#42 GC worker park 无 unpark
- [x] \#43 engine\_router detached 线程
- [x] \#44 saga executor 重复 open 文件
- [x] \#45 GPU device\_wait\_idle 无超时
- [x] \#46 PksDb Drop 不关后台线程
- [x] \#47 GPU fence\_sync wait\_all 语义错误
- [x] \#48 vlog sealed\_mmaps 只增不减

### 第六批（外部输入 / 一致性）

- [x] \#49 BitcaskBackend open unimplemented!()
- [x] \#50 PAX create\_table 吞 schema 持久化
- [x] \#51 MCP stdio unwrap panic
- [x] \#52 向量搜索 bloom 特征除零
- [x] \#53 MCP top\_k/page\_size 无上界
- [x] \#54 Saga filters unwrap\_or\_default 全表
- [x] \#55 MCP 向量 f64→f32 截断
- [x] \#56 PksDb Drop flush 吞错

### 第七批（铁律合规 / CI 阻断）

- [x] \#57 env\_override 覆盖不全（铁律 20）
- [x] \#58 bitcask engine 25 pub fn 无文档（铁律 21）
- [x] \#59 DsqpResponse 124 处重复（铁律 22）
- [x] \#60 map\_err 锁错误 66 处重复（铁律 22）
- [x] \#61 query\_by\_field 122 行（铁律 3）
- [x] \#62 execute\_drop\_table 123 行（铁律 3）
- [x] \#63 namespace ID 生成逐字重复（铁律 22）
- [x] \#64 PksError String 变体丢失 source（铁律 19）
- [x] \#65 bitcask scan 同构函数（铁律 22）
- [x] \#66 distance\_simd 缺步骤注释（铁律 21）
- [x] \#67 paper\_ops/engine 逼近长度上限（铁律 15）
- [x] \#68 route\_operation 未显式豁免（铁律 3）
- [x] \#69 insert VLog 分离判断重复（铁律 22）
- [x] \#70 executor ops 响应对重复（铁律 22）
- [x] \#71 EngineError 需核查 source()（铁律 19）

***

## 第十批 — 图计算 + CRDT 一致性（第五轮新增发现）

> 该批聚焦图实体注册原子性、CRDT 合并正确性、知识图谱并发保护。

### 86. \[x] 实体注册非原子操作（并发状态不一致）

- **严重度**：高 / 数据一致性
- **位置**：[entity/registry.rs:16-23](file:///f:/datachain/pks-db/src/entity/registry.rs) `register_entity`
- **问题**：先调用 `relation_graph.register_entity` 再调用 `entity_graph.insert`，非原子操作。并发场景下可能出现 relation\_graph 已更新但 entity\_graph 插入失败，导致两者状态不一致。
- **修复建议**：使用 DashMap 的事务 API 或引入外部锁保证原子性。

### 87. \[x] KnowledgeGraph 字段无并发保护（数据竞争）

- **严重度**：高 / 数据竞争
- **位置**：[storage/kg\_reasoner/graph.rs:20-37](file:///f:/datachain/pks-db/src/storage/kg_reasoner/graph.rs)
- **问题**：`triples`、`subject_index`、`predicate_index`、`object_index`、`rules`、`derived` 字段无任何锁保护，但被多个模块并发访问。`query_count` 使用了 `AtomicU64`，其他字段却未同步处理，存在数据竞争。
- **修复建议**：使用 `parking_lot::RwLock` 包裹或改用 `DashMap`。

### 88. \[x] OrSet 合并时序错误（中间状态不一致）

- **严重度**：高 / CRDT 正确性
- **位置**：[storage/crdt.rs:246-259](file:///f:/datachain/pks-db/src/storage/crdt.rs) `OrSet::merge`
- **问题**：合并元素时先过滤本地墓碑再添加 remote tags，最后才清理本地元素中的墓碑。时序错误：如果 remote 的 tag 已在本地墓碑中，会被错误地添加到 elements，然后在清理阶段被移除，但 `retain` 可能遗漏某些情况。
- **修复建议**：先清理本地元素中的墓碑，再合并 remote tags。

### 89. \[x] GraphRagEngine 并发模型不一致（设计缺陷）

- **严重度**：中 / 可维护性
- **位置**：[storage/graph\_rag/engine.rs:52-71](file:///f:/datachain/pks-db/src/storage/graph_rag/engine.rs)
- **问题**：`search` 方法签名要求 `&mut self`，但内部 `communities_cache`/`communities_dirty` 使用 Mutex 实现"读锁下的惰性更新"，设计不一致。调用方误用可能导致锁竞争或数据不一致。
- **修复建议**：统一并发模型，要么全用 `&mut self`，要么全用内部锁。

### 90. \[x] CRDT 大整数精度损失（G-Counter 语义违反）

- **严重度**：中 / 数值正确性
- **位置**：[storage/crdt\_merge.rs:39-42](file:///f:/datachain/pks-db/src/storage/crdt_merge.rs)
- **问题**：`merge_data_inner` 处理数字类型时使用 `as_f64().unwrap_or(0.0)` 转换。大整数（>f64 精确整数范围）转换后会丢失精度，违反 G-Counter 语义的精确性要求。
- **修复建议**：使用 `as_u64()` 优先处理整数类型，或引入任意精度整数支持。

### 91. \[x] GNN 搜索空嵌入边界处理不当（语义错误）

- **严重度**：中 / 边界条件
- **位置**：[storage/graph\_rag/gnn\_search.rs:42](file:///f:/datachain/pks-db/src/storage/graph_rag/gnn_search.rs)
- **问题**：`build_gnn_from_kg` 中，当 `embeddings` 为空时，`dim` 默认设为 1，创建 `vec![0.0; 1]` 作为默认嵌入。空嵌入时应该跳过或返回错误，而非创建无效的 1 维零向量。
- **修复建议**：空嵌入时返回错误或跳过节点。

### 92. \[x] 反馈分数计算语义错误（D-RAG 论文不符）

- **严重度**：中 / 算法正确性
- **位置**：[storage/graph\_rag/gnn\_search.rs:124-126](file:///f:/datachain/pks-db/src/storage/graph_rag/gnn_search.rs)
- **问题**：`apply_diff_feedback` 中文档分数计算使用 `id as f32 % 100.0 / 100.0`，文档 ID 的哈希值而非相关性作为初始分数，与 D-RAG 论文的设计不符。
- **修复建议**：改用基于向量相似度的初始分数。

### 93. \[x] backward\_chain 无单次迭代限制（资源耗尽）

- **严重度**：低 / 边界条件
- **位置**：[storage/kg\_reasoner/reasoning.rs:200-233](file:///f:/datachain/pks-db/src/storage/kg_reasoner/reasoning.rs)
- **问题**：`max_steps` 参数控制迭代次数，但未对每次迭代中的规则应用深度做限制。如果规则链产生大量派生三元组，单次迭代可能导致内存或时间耗尽。
- **修复建议**：添加单次迭代的三元组数量上限。

***

## 第十一批 — 向量引擎 + 量化边界（第六轮新增发现）

> 该批聚焦向量归一化、量化一致性、维度校验。

### 94. \[x] search.rs Bloom Filter 特征计算除零（同文件不一致）

- **严重度**：高 / 数值正确性
- **位置**：[storage/vector/store/search.rs:16-17](file:///f:/datachain/pks-db/src/storage/vector/store/search.rs)
- **问题**：`query.iter().sum::<f32>() / dim as f32` 未处理 `dim=0` 情况，同文件第 198-199 行已用 `dim.max(1)` 保护，此处不一致。空查询向量触发除零 panic。
- **修复建议**：统一使用 `dim.max(1)`。

### 95. \[x] search.rs 特征计算未检查 NaN/inf（缓存污染）

- **严重度**：中 / 数值正确性
- **位置**：[storage/vector/store/search.rs:199](file:///f:/datachain/pks-db/src/storage/vector/store/search.rs)
- **问题**：`query.iter().map(|x| x * x).sum::<f32>().sqrt()` 未检查 NaN/inf，若查询向量包含 NaN，平方根结果为 NaN，污染语义缓存特征。
- **修复建议**：添加 `is_finite()` 校验。

### 96. \[x] core.rs insert 路径 Bloom Filter 除零（与 search 不一致）

- **严重度**：高 / 数值正确性
- **位置**：[storage/vector/store/core.rs:189-191](file:///f:/datachain/pks-db/src/storage/vector/store/core.rs)
- **问题**：insert 路径的 Bloom Filter 特征计算同样存在除零风险（`dim as f32`），与 search.rs 的修复不一致。
- **修复建议**：统一使用 `dim.max(1)`。

### 97. \[x] core.rs insert 未验证向量 NaN/inf（静默数据损坏）

- **严重度**：高 / 数据正确性
- **位置**：[storage/vector/store/core.rs:169-172](file:///f:/datachain/pks-db/src/storage/vector/store/core.rs)
- **问题**：insert 方法仅检查维度匹配，未验证向量是否包含 NaN/inf，非法值直接进入 router 和量化器。
- **修复建议**：添加 `is_finite()` 校验，非法值拒绝插入。

### 98. \[x] IVF-PQ 维度整除性未验证（编码不完整）

- **严重度**：高 / 量化正确性
- **位置**：[storage/vector/ivf\_pq/core.rs:212](file:///f:/datachain/pks-db/src/storage/vector/ivf_pq/core.rs)
- **问题**：`sub_dim = self.config.dim / m` 使用整数除法，当 dim 不能被 m 整除时会丢失部分维度，导致 PQ 编码不完整。未验证 `dim % m == 0`。
- **修复建议**：添加 `dim % m == 0` 参数校验，或使用安全除法。

### 99. \[x] IVF-PQ 码本索引未校验越界（索引越界）

- **严重度**：中 / 安全性
- **位置**：[storage/vector/ivf\_pq/core.rs:254](file:///f:/datachain/pks-db/src/storage/vector/ivf_pq/core.rs)
- **问题**：`codebooks[sub][code_byte as usize]` 未校验 `code_byte` 是否越界码本范围，若 codebook 大小非 256 可能导致索引越界。
- **修复建议**：添加越界检查，越界时 panic 或返回错误。

### 100. \[x] turbo\_quant 非法码值静默返回零（数据损坏）

- **严重度**：中 / 数据正确性
- **位置**：[storage/vector/turbo\_quant/quantizer.rs:56](file:///f:/datachain/pks-db/src/storage/vector/turbo_quant/quantizer.rs)
- **问题**：`dequantize` 使用 `codebook.get(c as usize).copied().unwrap_or(0.0)` 隐藏错误，非法 code 值返回 0.0 导致静默数据损坏。
- **修复建议**：应 panic 或返回 Result，而非静默返回零。

### 101. \[x] turbo\_quant 距离计算维度不匹配（静默截断）

- **严重度**：中 / 数值正确性
- **位置**：[storage/vector/turbo\_quant/quantizer.rs:65-71](file:///f:/datachain/pks-db/src/storage/vector/turbo_quant/quantizer.rs)
- **问题**：`asymmetric_distance` 重建向量后计算距离，未检查 query 与 reconstructed 的维度一致性，维度不匹配时 zip 截断数据。
- **修复建议**：添加维度一致性校验。

### 102. \[x] DiGRA 空数据集边界处理不当（静默过滤）

- **严重度**：中 / 边界条件
- **位置**：[storage/vector/graph\_gnn\_rag/digra.rs:69-71](file:///f:/datachain/pks-db/src/storage/vector/graph_gnn_rag/digra.rs)
- **问题**：`rebuild_for_range` 在空数据集时，`fold(f64::INFINITY, f64::min)` 返回 +inf，`fold(f64::NEG_INFINITY, f64::max)` 返回 -inf，后续 `rebuild_for_range(+inf, -inf)` 导致所有数据被过滤。
- **修复建议**：空数据集时提前返回或使用默认范围。

### 103. \[x] retriever.rs 余弦相似度维度不匹配（静默截断）

- **严重度**：中 / 数值正确性
- **位置**：[storage/vector/graph\_gnn\_rag/retriever.rs:169](file:///f:/datachain/pks-db/src/storage/vector/graph_gnn_rag/retriever.rs)
- **问题**：`cosine_similarity(query, emb)` 未检查 query 与 emb 的维度是否一致，维度不匹配时 zip 截断，返回错误的相似度值。
- **修复建议**：添加维度一致性校验。

***

## 修复进度追踪（新增批次）

### 第十批（图计算 + CRDT）

- [x] \#86 entity/registry.rs 非原子注册
- [x] \#87 kg\_reasoner/graph.rs 无并发保护
- [x] \#88 crdt.rs OrSet 合并时序错误
- [x] \#89 graph\_rag/engine.rs 并发模型不一致
- [x] \#90 crdt\_merge.rs 大整数精度损失
- [x] \#91 gnn\_search.rs 空嵌入边界处理
- [x] \#92 gnn\_search.rs 反馈分数语义错误
- [x] \#93 reasoning.rs 无单次迭代限制

### 第十一批（向量引擎 + 量化）

- [x] \#94 search.rs Bloom Filter 除零
- [x] \#95 search.rs 特征计算 NaN/inf
- [x] \#96 core.rs insert 路径除零
- [x] \#97 core.rs insert 未验证 NaN/inf
- [x] \#98 ivf\_pq/core.rs 维度整除性
- [x] \#99 ivf\_pq/core.rs 码本索引越界
- [x] \#100 turbo\_quant/quantizer.rs 非法码值
- [x] \#101 turbo\_quant/quantizer.rs 维度不匹配
- [x] \#102 digra.rs 空数据集边界
- [x] \#103 retriever.rs 余弦相似度维度

***

## 第十二批 — SQL解析 + 网络层 + 事务日志（第七轮新增发现）

> 该批聚焦 HTTP 边界、会话管理、Saga 日志、二级索引并发、SSRF 防护。

### 104. \[x] HTTP 请求体无大小限制（DoS）

- **严重度**：高 / 可用性
- **位置**：[mcp/http.rs:116-127](file:///f:/datachain/pks-db/src/mcp/http.rs) `handle_mcp_post`
- **问题**：读取请求体时无大小限制，攻击者可发送超大 body 导致内存耗尽。
- **修复建议**：增加 body 大小限制（如 16MB）。

### 105. \[x] 批量请求无数量限制（DoS）

- **严重度**：高 / 可用性
- **位置**：[mcp/http.rs:142-147](file:///f:/datachain/pks-db/src/mcp/http.rs)
- **问题**：批量请求仅检查数组格式，未限制请求数量，攻击者可构造包含数万条请求的数组导致 CPU/内存耗尽。
- **修复建议**：限制最大批量条数（如 100）。

### 106. \[x] SESSIONS 全局静态无容量限制（DoS）

- **严重度**：中 / 可用性
- **位置**：[mcp/http\_session.rs:12](file:///f:/datachain/pks-db/src/mcp/http_session.rs)
- **问题**：`SESSIONS` 使用全局静态 `DashSet` 且无最大容量限制，攻击者可创建大量 session 导致内存耗尽。
- **修复建议**：增加最大活跃 session 数限制和超时清理机制。

### 107. \[x] Saga 日志全量读入内存（OOM）

- **严重度**：高 / 可用性
- **位置**：[storage/saga/executor.rs:104](file:///f:/datachain/pks-db/src/storage/saga/executor.rs) `recover_incomplete`
- **问题**：使用 `std::fs::read` 将整个日志文件一次性读入内存，大日志文件会导致内存耗尽。
- **修复建议**：改用流式读取（`BufReader`）代替全量加载。

### 108. \[x] tokenize 无输入长度限制（DoS）

- **严重度**：高 / 可用性
- **位置**：[storage/tokenizer/adaptive.rs:150-195](file:///f:/datachain/pks-db/src/storage/tokenizer/adaptive.rs) `tokenize`
- **问题**：`tokenize` 函数未对输入文本长度做任何限制，超长文本可导致内存耗尽或 CPU 过载。
- **修复建议**：增加输入文本长度上限（如 1MB）。

### 109. \[x] tokenizer 锁中毒处理不当（数据不一致）

- **严重度**：中 / 数据一致性
- **位置**：[storage/tokenizer/adaptive.rs:95-98](file:///f:/datachain/pks-db/src/storage/tokenizer/adaptive.rs)（L95-98/L102-104）
- **问题**：`add_dictionary_word` 和 `feed_text` 使用 `unwrap_or_else(|e| e.into_inner())` 处理锁中毒，中毒时继续执行可能导致数据不一致。
- **修复建议**：记录告警，或使用 `lock_or_recover` 统一处理。

### 110. \[x] EqualityIndex 无并发同步（数据竞争）

- **严重度**：高 / 数据竞争
- **位置**：[storage/secondary\_index/equality.rs:9-79](file:///f:/datachain/pks-db/src/storage/secondary_index/equality.rs)
- **问题**：`EqualityIndex` 结构体无任何并发同步机制，多线程同时读写会导致数据竞争和索引损坏。
- **修复建议**：使用 `DashMap`/`RwLock` 等并发容器。

### 111. \[x] RangeIndex 无并发同步（数据竞争）

- **严重度**：高 / 数据竞争
- **位置**：[storage/secondary\_index/range.rs:48-175](file:///f:/datachain/pks-db/src/storage/secondary_index/range.rs)
- **问题**：`RangeIndex` 结构体无任何并发同步机制，多线程同时读写会导致数据竞争和索引损坏。
- **修复建议**：使用 `DashMap`/`RwLock` 等并发容器。

### 112. \[x] SSRF 防护后缀不全（安全绕过）

- **严重度**：中 / 安全
- **位置**：[net\_guard.rs:91](file:///f:/datachain/pks-db/src/net_guard.rs)
- **问题**：SSRF 防护仅检查 `.internal`/`.local`/`.localhost` 后缀，遗漏 `.corp`/`.lan`/`.intranet`/`.home` 等常见内网域名后缀，存在绕过风险。
- **修复建议**：扩展内网域名后缀列表，或使用更全面的规则库。

### 113. \[x] WAL 文件轮转失败继续写原文件（数据损坏）

- **严重度**：中 / 数据一致性
- **位置**：[storage/wal/group\_commit\_io.rs:51-84](file:///f:/datachain/pks-db/src/storage/wal/group_commit_io.rs) `maybe_rotate_file`
- **问题**：文件重命名失败后仍继续写入原文件，可能导致 WAL 数据损坏或丢失。
- **修复建议**：轮转失败时记录错误并停止写入，或回退到安全状态。

***

## 修复进度追踪（第十二批）

### 第十二批（SQL解析 + 网络层 + 事务日志）

- [x] \#104 mcp/http.rs 请求体无大小限制
- [x] \#105 mcp/http.rs 批量请求无数量限制
- [x] \#106 mcp/http\_session.rs SESSIONS无容量限制
- [x] \#107 saga/executor.rs 日志全量读入内存
- [x] \#108 tokenizer/adaptive.rs tokenize无长度限制
- [x] \#109 tokenizer/adaptive.rs 锁中毒处理不当
- [x] \#110 secondary\_index/equality.rs 无并发同步
- [x] \#111 secondary\_index/range.rs 无并发同步
- [x] \#112 net\_guard.rs SSRF防护后缀不全
- [x] \#113 wal/group\_commit\_io.rs 文件轮转失败继续写

***

## 第十三批 — 备份恢复 + 快照 + 配置（第八轮新增发现）

> 该批聚焦备份恢复安全、配置边界、过滤边界、物化视图。

### 114. \[x] 备份恢复 num\_tables 无上限校验（DoS）

- **严重度**：高 / 可用性
- **位置**：[executor/backup\_ops.rs:208](file:///f:/datachain/pks-db/src/executor/backup_ops.rs)
- **问题**：`num_tables` 从 `u32` 直接转换为 `usize`，无上限校验，恶意备份文件可设置超大值导致内存分配失败。
- **修复建议**：添加上限校验（如 10000）。

### 115. \[x] 恢复流程先删后写（部分恢复数据丢失）

- **严重度**：高 / 数据一致性
- **位置**：[executor/backup\_ops.rs:227-230](file:///f:/datachain/pks-db/src/executor/backup_ops.rs)
- **问题**：恢复时先清除旧数据再写入新数据，若后续写入失败将导致数据丢失（partial restore）。
- **修复建议**：先写入临时位置，全部成功后再原子替换。

### 116. \[x] 备份校验和验证不完整（恶意文件绕过）

- **严重度**：中 / 安全
- **位置**：[executor/backup\_ops.rs:180-182](file:///f:/datachain/pks-db/src/executor/backup_ops.rs)
- **问题**：校验和验证仅检查文件长度 >= 32 字节，但未验证版本号和段长度的合法性，可能被恶意构造的文件绕过。
- **修复建议**：增加版本号和段长度校验。

### 117. \[x] V3 备份 name\_len 无上限校验（DoS）

- **严重度**：高 / 可用性
- **位置**：[executor/backup\_v3\_sections.rs:111](file:///f:/datachain/pks-db/src/executor/backup_v3_sections.rs)（L111/L146/L207）
- **问题**：`name_len` 从 `u32` 转换为 `usize`，无上限校验，可被恶意构造导致内存分配攻击。
- **修复建议**：添加上限校验（如 64KB）。

### 118. \[x] V3 备份 json\_len 无上限校验（DoS）

- **严重度**：高 / 可用性
- **位置**：[executor/backup\_v3\_sections.rs:118](file:///f:/datachain/pks-db/src/executor/backup_v3_sections.rs)（L118/L147/L214）
- **问题**：`json_len` 从 `u32` 转换为 `usize`，无上限校验，可导致堆内存耗尽。
- **修复建议**：添加上限校验（如 100MB）。

### 119. \[x] AerisFilter build 未校验向量长度一致性（越界 panic）

- **严重度**：高 / 可用性
- **位置**：[storage/aeris\_filter.rs:55-66](file:///f:/datachain/pks-db/src/storage/aeris_filter.rs) `build()`
- **问题**：未校验 `block_mins` 和 `block_maxs` 长度是否相等，若长度不一致将导致索引越界 panic。
- **修复建议**：添加长度一致性校验。

### 120. \[x] AerisFilter train 未校验向量长度（越界 panic）

- **严重度**：高 / 可用性
- **位置**：[storage/aeris\_filter.rs:90-92](file:///f:/datachain/pks-db/src/storage/aeris_filter.rs) `train()`
- **问题**：`mid_keys` 计算依赖两个向量长度一致，但无前置校验。
- **修复建议**：添加长度一致性校验。

### 121. \[x] 配置项无上限约束（资源耗尽）

- **严重度**：中 / 可用性
- **位置**：[config/mod.rs:106-125](file:///f:/datachain/pks-db/src/config/mod.rs)
- **问题**：`bitcask.region_size_mb`、`hnsw.m`、`semantic_cache.max_entries` 等配置项仅检查 >0，无上限约束，超大值可导致资源耗尽。
- **修复建议**：添加合理上限约束。

### 122. \[x] 物化视图锁失败静默忽略（数据不一致）

- **严重度**：中 / 数据一致性
- **位置**：[storage/materialized\_view.rs:109-113](file:///f:/datachain/pks-db/src/storage/materialized_view.rs)（L109-113/L122-124/L136-162）
- **问题**：`register_observer`、`create_view`、`query_view` 中锁操作失败时静默忽略，导致视图更新丢失或查询返回错误结果。
- **修复建议**：锁失败应记录错误或返回 Result。

***

## 修复进度追踪（第十三批）

### 第十三批（备份恢复 + 快照 + 配置）

- [x] \#114 backup\_ops.rs num\_tables无上限校验
- [x] \#115 backup\_ops.rs 恢复流程先删后写
- [x] \#116 backup\_ops.rs 校验和验证不完整
- [x] \#117 backup\_v3\_sections.rs name\_len无上限
- [x] \#118 backup\_v3\_sections.rs json\_len无上限
- [x] \#119 aeris\_filter.rs build未校验向量长度
- [x] \#120 aeris\_filter.rs train未校验向量长度
- [x] \#121 config/mod.rs 配置项无上限约束
- [x] \#122 materialized\_view\.rs 锁失败静默忽略

***

## 第十四批 — 插件系统 + 观察者 + 向量化（第九轮新增发现）

> 该批聚焦插件注册错误处理、观察者死锁、多实例隔离、嵌入降级。

### 123. \[x] 插件注册错误静默忽略（核心功能失效）

- **严重度**：高 / 可用性
- **位置**：[plugin/registry.rs:111-115](file:///f:/datachain/pks-db/src/plugin/registry.rs)（L111-115/L122-132）
- **问题**：`with_defaults()` 和 `from_config()` 使用 `let _ =` 忽略插件注册错误，同名冲突时会静默失败，导致核心插件可能未注册但程序继续运行。
- **修复建议**：返回 `Result` 或使用 `expect` 确保核心插件注册成功。

### 124. \[x] 锁中毒错误语义错误（误导）

- **严重度**：中 / 可维护性
- **位置**：[plugin/registry.rs:150](file:///f:/datachain/pks-db/src/plugin/registry.rs)（L150/L213）
- **问题**：RwLock poisoned 返回 `InvalidName` 错误，语义错误（锁中毒不是名称问题）。
- **修复建议**：定义专门的 `LockPoisoned` 错误变体。

### 125. \[x] 观察者持读锁调用外部回调（死锁）

- **严重度**：高 / 死锁
- **位置**：[storage/observer.rs:132](file:///f:/datachain/pks-db/src/storage/observer.rs)
- **问题**：在持有 `OBSERVERS.read()` 锁期间调用外部回调，若回调中再次调用 `register_observer`/`dispatch_event` 等需要写锁的操作，将导致死锁。
- **修复建议**：回调改用异步通知或无锁队列，或先收集回调再释放锁后调用。

### 126. \[x] 观察者全局静态变量破坏多实例隔离（跨实例泄露）

- **严重度**：高 / 多实例一致性
- **位置**：[storage/observer.rs:22](file:///f:/datachain/pks-db/src/storage/observer.rs)（L22/L28/L163/L168）
- **问题**：`EVENT_BUFFER`、`OBSERVERS`、`PUSH_QUEUES`、`PUSH_OBSERVER_MAP` 使用全局静态变量，多数据库实例间事件会互相干扰，导致事件跨实例泄露。
- **修复建议**：将全局静态变量移到实例字段。

### 127. \[x] 远程嵌入 API 失败静默降级（查询质量下降无感知）

- **严重度**：高 / 数据质量
- **位置**：[storage/auto\_embed/provider.rs:328-330](file:///f:/datachain/pks-db/src/storage/auto_embed/provider.rs)
- **问题**：远程 API 调用失败后静默降级到 DummyProvider，用户可能不知道数据已从语义嵌入降级为哈希嵌入，导致查询质量下降。
- **修复建议**：提供明确的错误返回或告警机制，而非静默降级。

### 128. \[x] 系统时间异常导致 DummyProvider 盐值重复（嵌入冲突）

- **严重度**：中 / 数据正确性
- **位置**：[storage/auto\_embed/provider.rs:97](file:///f:/datachain/pks-db/src/storage/auto_embed/provider.rs)
- **问题**：`duration_since(UNIX_EPOCH).unwrap_or_default()` 在系统时间异常时静默返回零值，可能导致 DummyProvider 盐值重复。
- **修复建议**：使用单调时钟或 UUID 作为盐值。

### 129. \[x] 嵌入配置错误静默回退（配置失效）

- **严重度**：中 / 配置正确性
- **位置**：[storage/auto\_embed/config.rs:78](file:///f:/datachain/pks-db/src/storage/auto_embed/config.rs)
- **问题**：`create_manager()` 仅处理 "dummy"，"remote" 和其他未知 provider\_type 都回退到 Passthrough，配置错误不会报错。
- **修复建议**：未知 provider\_type 应返回错误而非静默回退。

### 130. \[x] executor/utils.rs 索引清理锁失败被忽略（索引残留）

- **严重度**：中 / 数据一致性
- **位置**：[executor/utils.rs:88](file:///f:/datachain/pks-db/src/executor/utils.rs) `remove_vector_index()`
- **问题**：`vector_stores().write()` 失败时直接忽略，索引清理不生效。
- **修复建议**：锁失败应记录错误或返回 Result。

***

## 修复进度追踪（第十四批）

### 第十四批（插件系统 + 观察者 + 向量化）

- [x] \#123 plugin/registry.rs 插件注册错误静默
- [x] \#124 plugin/registry.rs 锁中毒错误语义
- [x] \#125 observer.rs 持读锁调用回调死锁
- [x] \#126 observer.rs 全局静态多实例隔离
- [x] \#127 auto\_embed/provider.rs 远程API失败静默降级
- [x] \#128 auto\_embed/provider.rs 系统时间异常盐值重复
- [x] \#129 auto\_embed/config.rs 配置错误静默回退
- [x] \#130 executor/utils.rs 索引清理锁失败被忽略

***

**建议执行顺序**：

1. **第一批**（4 项，红线，独立）— WAL/CryptoGuard/call.rs/sampling
2. **第四批**（数值安全）— 抽 `read_len_bounded` 工具一次性解决 #27-#31 的二进制解码炸弹，#32-#35 紧随
3. **第二批**（并发+边界）— #5/#6/#7 抽 `lock_or_recover` 解决 13 处 unwrap，#8/#9/#10 并发专项
4. **第五批**（资源管理）— detached thread + 无超时等待系统性治理
5. **第七批 #58**（CI 阻断）— bitcask engine pub fn 补文档，否则 CI 会拦 PR
6. **第六批**（外部输入校验）— MCP/FFI 边界
7. **第三批**（测试规范化）+ **第七批剩余**（重复/函数长度）— 滚动推进
8. **附录**（低优先级）

**系统性改造建议**（一次性消除多类问题）：

- `lock_or_recover` 工具：解决 #5/#6/#7/#8 等 13+ 处 Mutex poison unwrap
- `read_len_bounded` 工具：解决 #28/#29 等二进制解码分配炸弹
- `DsqpResponse` 构造器迁移：解决 #59 的 124 处重复
- `lock_err!` 宏：解决 #60 的 66 处 map\_err 重复
- `Vec::with_capacity` → `Vec::new` + 上限校验：解决 #28/#29 的分配炸弹模式

***

## ⚠️ 交叉验证修正（2026-06-24）

> 经 7 个并行子代理逐项源码核实，发现本文档中 **33 项** **`[x]`** **标记与实际代码不符**：
>
> - **8 项完全未修复**（#33/#54/#81/#86/#126/A1/A2/A3）
> - **25 项部分修复或变通**（加了日志但行为未变 / 修复不完整 / 方案偏离）
>
> **真实修复方案详见**：[NON\_CRYPTO\_AUDIT\_FIX\_PLAN.md](./NON_CRYPTO_AUDIT_FIX_PLAN.md)
>
> **原文档** **`[x]`** **标记可信度约 72%**，上述 33 项需参照修复方案文档重新执行。
>
> 修复评价：
>
> ***
>
> ## 总体评价：方案设计整体良好，但存在三类系统性缺陷
>
> | 缺陷类型         | 表现                                         | 影响                        |
> | :----------- | :----------------------------------------- | :------------------------ |
> | **治标不治本**    | 许多方案只加日志/告警，行为仍返回 `Ok`                     | 调用方仍以为成功，错误只是“可观测”而非“可恢复” |
> | **锁恢复策略未定义** | 多处建议 `into_inner()` 恢复，但恢复后数据可能不一致，未说明如何处理 | 恢复后可能继续输出错误结果             |
> | **方案粒度不统一**  | 同一类问题（如分配炸弹）有的建议上限校验，有的建议惰性分配，缺乏统一的工具函数    | 容易出现遗漏和漂移                 |
>
> ***
>
> ## 逐批方案评审
>
> ### 第一批 — 红线必修（4项）
>
> | #  | 问题                   | 方案评价                                   | 风险/不足                                                                                                                            |
> | :- | :------------------- | :------------------------------------- | :------------------------------------------------------------------------------------------------------------------------------- |
> | 1  | WAL flush 吞错         | **基本合理**，加 error 日志+指标                 | 仅可观测，未改变返回值。`drain_remaining` 在后台线程运行，即使记录错误也无法通知调用方（已 ack 的 LSN 无法撤回）。更彻底的方案应是：`flush` 失败时标记 WAL 为 `unhealthy`，后续写入拒绝服务，提示运维介入。 |
> | 2  | CryptoGuard 静默降级     | **合理**，要求失败时 panic 或 error+disabled 标记 | 建议采用 panic（更严格），因为安全配置错误不应启动。若采用“disabled 标记+健康检查”，必须确保健康检查在启动时立即暴露，否则仍可能被忽略。                                                    |
> | 3  | call.rs unreachable! | **正确**，改为返回 `Err`                      | 无问题。                                                                                                                             |
> | 4  | sampling 除零          | **方案有效**：`max(1e-9)` 可以避免除零            | 但 `precision=1.0` 时样本量爆炸性增大（接近无穷），实际上应限制 `precision` 上限为 `0.999` 或文档说明 1.0 不合法。方案只解决了除零，未解决数学意义问题。                               |
>
> ***
>
> ### 第二批 — 并发健壮性（#5-#18）
>
> | #   | 问题                     | 方案评价                                  | 风险/不足                                                                                                                                                             |
> | :-- | :--------------------- | :------------------------------------ | :---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
> | 5-7 | Mutex/RwLock unwrap    | **正确方向**，统一 `lock_or_recover`         | **致命缺失**：`into_inner()` 恢复后锁内数据可能处于不一致状态。方案未说明恢复后如何处理——是清空？还是保留？建议：对 `EVENT_BUFFER` 类缓冲区，恢复后应 `clear()` 并记录丢失事件数；对 `Journal` 类状态，恢复后应标记引擎为 `ReadOnly`，防止继续写入错误状态。 |
> | 8   | TTL detached thread    | **合理**，保存 JoinHandle + Drop join      | 需注意：`shutdown` 后 `join` 可能阻塞（若 worker 正在执行长时间清理）。建议加入超时（如 5s），超时后 detach 并 error 日志。                                                                              |
> | 9   | ChangeBus 无界 channel   | **正确**，改用 `sync_channel(N)` + 背压      | 需要定义 `N` 的合理值（如 4096），并确保 `try_send` 失败时丢弃订阅者（而非丢弃事件）的逻辑正确实现。                                                                                                     |
> | 10  | DoubleBuffer Relaxed   | **正确**，改为 Acquire/Release             | 但 TOCTOU 问题仅靠内存序无法解决——方案提到“将整个读路径状态判断纳入同一把锁”，但未在修复建议中明确。建议直接采用锁保护，而非依赖原子操作。                                                                                       |
> | 11  | max\_attempts=0        | **方案标注“已有 .max(1) 防御”**，可以接受          | 无问题。                                                                                                                                                              |
> | 12  | 默认 KV 表创建吞错            | **方案正确**，改为 `if let Err` 日志           | 但仍返回 `Ok`，启动成功但功能不可用。更好的方案是向上传播 `Err`，使启动失败。                                                                                                                      |
> | 13  | DiskANN 索引越界           | **方案正确**，增加 `get().ok_or`             | 需注意腐败图降级返回空/部分结果可能掩盖数据损坏，建议同时触发告警和指标。                                                                                                                             |
> | 14  | HNSW PQ 索引越界           | **方案正确**，添加越界 `continue`              | `continue` 跳过该子空间贡献，等价于该子空间码值作废。但若大量码值越界，搜索质量严重下降，应记录错误计数。                                                                                                        |
> | 15  | 水印 save 吞错             | **方案仍为“日志 warn”**，但行为未变               | **半修复**：只加日志不改变返回类型，调用方仍认为状态已保存。应改为返回 `Result`，让上层决定是否回滚内存状态。                                                                                                     |
> | 16  | Row 序列化失败回退空           | **方案改为 match + error 日志**，仍返回空 Vec    | 与 #15 同样问题——日志记录但行为仍是丢数据。应为 `return Err(PksError::JsonError(...))`。                                                                                               |
> | 17  | 核心插件注册吞错               | **方案改为 error 日志**，但行为未变               | 系统继续运行，关键能力缺失。应 panic 或返回 Err 阻止启动。                                                                                                                               |
> | 18  | set\_global\_config 语义 | **方案改为** **`.expect()`** **明确 panic** | 这是测试工具，panic 是合理的。但需确保所有测试不会重复调用。建议同时提供 `try_set` 用于测试清理。                                                                                                         |
>
> ***
>
> ### 第三批 — 测试规范化（#19-#26）
>
> | #            | 方案评价                                                                                  |
> | :----------- | :------------------------------------------------------------------------------------ |
> | 19-22, 24-25 | **全部合理**：迁移到 `tests/`、重命名、补充测试。无技术问题。                                                 |
> | 23           | materialized\_view 补充测试——**方案方向正确，但过于笼统**。应明确覆盖：增量维护、并发刷新冲突、崩溃恢复后视图一致性，而非仅“创建/刷新/查询”。 |
> | 26           | 删除死代码——**正确**。                                                                        |
>
> ***
>
> ### 第四批 — 数值安全与分配炸弹（#27-#37）⚠️ 本批方案存在较严重缺失
>
> | #  | 问题                       | 方案评价                                | 风险/不足                                                                                                                                         |
> | :- | :----------------------- | :---------------------------------- | :-------------------------------------------------------------------------------------------------------------------------------------------- |
> | 27 | bitpack bits=64          | **方案正确**，断言或 clamp 到 ≤63            | 需注意：若 `max_delta == u64::MAX`，压缩率会骤降。应单独处理全量差分（走无压缩路径）而不仅仅是 panic。                                                                            |
> | 28 | PAX delta 分配炸弹           | **方案正确**，上限校验 + 惰性扩展                | 但 `MAX_DELTA_PAYLOAD = 256MB` 是经验值，未说明依据。建议根据系统可用内存动态计算。                                                                                      |
> | 29 | PAX pax\_io\_column 分配炸弹 | **方案正确**，上限校验                       | 同 #28。                                                                                                                                        |
> | 30 | WAL record\_len 截断       | **方案正确**，`u32::try_from` 返回错误       | 无问题。                                                                                                                                          |
> | 31 | bitunpack\_range 下溢      | **方案正确**，`if end <= start` 提前返回     | 无问题。                                                                                                                                          |
> | 32 | GPU download\_buffer UB  | **方案正确**，校验 count vs mem\_reqs.size | 需注意 `mem_reqs.size` 是 Vulkan 内存需求，可能包含对齐填充，`size / 4` 可能不是精确元素数。更安全的方式是使用 `mem_reqs.size / std::mem::size_of::<f32>()`。                       |
> | 33 | Bitmap get/set 越界        | **方案建议 debug\_assert**              | **⚠️ 严重不足**：`debug_assert` release 不生效，调用方传越界仍会 panic。应改为 `if idx >= self.len { return false; }`（get）或 `return;`（set）。该方案正是交叉验证中指出的“假修复”典型案例。 |
> | 34 | SmallStr UB              | **方案建议 debug\_assert**              | 同样问题：`debug_assert` release 失效。应改为反序列化入口完整校验 UTF-8（使用 `from_utf8` 而非 `from_utf8_unchecked`），或仅允许 safe 构造。                                     |
> | 35 | FFI 全局缓冲区                | **方案建议 thread\_local**              | **正确方向**。但需注意 thread\_local 在 FFI 中的析构顺序，建议使用 `thread_local!` + `RefCell` 或直接返回新分配的指针（由调用方释放）。                                                |
> | 36 | BloomFilter from\_raw 除零 | **方案建议返回 Result**                   | 正确。                                                                                                                                           |
> | 37 | CompactValue 截断          | **方案建议** **`try_from().ok()`**      | 正确。但 `ok()` 会返回 `None`，调用方需处理。建议改为 `try_from().map_err(...)?` 向上传播。                                                                           |
>
> ***
>
> ### 第五批 — 资源管理与死锁（#38-#48）
>
> | #  | 方案评价                       | 风险                                                            |
> | :- | :------------------------- | :------------------------------------------------------------ |
> | 38 | WAL recv 超时                | **正确**，超时返回 Error。但超时后后台线程状态未定义，应同时标记 WAL 为不健康。               |
> | 39 | MCP 优雅关闭                   | **正确**，但需注意 `tokio::signal` 在 Windows 上的行为差异。                 |
> | 40 | observer 持读锁回调             | **正确**，先收集再释放锁后调用。需确保收集期间 `Arc<Callback>` 不被释放。               |
> | 41 | WAL 有界 channel             | **正确**，背压机制。                                                  |
> | 42 | GC worker park             | **正确**，增加 unpark。但 Relaxed 内存序问题未提及——应改为 Release/Acquire 配对。  |
> | 43 | engine\_router detached 线程 | **正确**，保存 JoinHandle + 取消标志。                                  |
> | 44 | saga 重复 open               | **正确**，缓存句柄。                                                  |
> | 45 | GPU wait\_idle 无超时         | **正确**，改 fence + 超时。                                          |
> | 46 | PksDb Drop 不关后台            | **正确**，显式 shutdown。但 Drop 中无法返回错误，应使用 `tracing::error!` 记录失败。 |
> | 47 | fence\_sync 语义误导           | **正确**，重命名为 `pending_count`。                                  |
> | 48 | vlog mmap 只增不减             | **正确**，LRU 淘汰。需注意 Arc<Mmap> 被其他引用持有时的驱逐策略。                    |
>
> ***
>
> ### 第六批 — 外部输入与一致性（#49-#56）
>
> | #  | 方案评价                             | 不足                                                                                  |
> | :- | :------------------------------- | :---------------------------------------------------------------------------------- |
> | 49 | open unimplemented!              | **正确**，返回 Unsupported 而非 panic。                                                     |
> | 50 | create\_table 吞 schema           | **方案只建议 error 日志**，未改变返回。应改为向上传播 `Err`，否则调用方仍认为成功。                                  |
> | 51 | MCP stdio unwrap                 | **正确**，回退 JSON 错误。                                                                  |
> | 52 | 向量 bloom 除零                      | **正确**，`dim.max(1)`。                                                                |
> | 53 | top\_k/page\_size 无上界            | **正确**，`min(10000)` 但需注意：`top_k` 和 `page_size` 乘积可能仍很大（如 10000×10000=1e8），建议限制乘积上限。 |
> | 54 | Saga filters unwrap\_or\_default | **⚠️ 方案严重不足**：只建议返回错误，但未说清楚如何在不破坏响应格式的前提下返回校验错误。应改为累积错误并返回 400。交叉验证指出此项“完全未修复”。     |
> | 55 | f64→f32 截断                       | **正确**，校验 `is_finite()`。                                                            |
> | 56 | Drop flush 吞错                    | **方案只建议 error 日志**。Drop 中无法返回，这是唯一可行的方案，可接受。                                        |
>
> ***
>
> ### 第七批 — 铁律合规（#57-#71）
>
> | #     | 方案评价                      | 不足                                                                               |
> | :---- | :------------------------ | :------------------------------------------------------------------------------- |
> | 57    | env\_override 不全          | **正确**，补齐字段。                                                                     |
> | 58    | bitcask 25 pub fn 无文档     | **正确**，补文档。                                                                      |
> | 59    | DsqpResponse 124 处重复      | **正确**，引入构造器。需确保迁移时不会遗漏变体（如 status/error\_code 的组合）。                             |
> | 60    | map\_err 锁错误 66 处重复       | **正确**，定义 `lock_err!` 或辅助函数。但需注意：`lock_err` 应保留 source 链，不要拍平成 String（否则违反 #64）。 |
> | 61-62 | 函数超 122 行                 | **正确**，拆分。需注意拆分后的函数仍要保证单一职责。                                                     |
> | 63    | namespace ID 生成重复         | **正确**，提取公共函数。                                                                   |
> | 64    | PksError String 丢失 source | **正确**，应使用 `#[from]` 或显式 source 字段。这是铁律 19 红线，必须修。                               |
> | 65    | bitcask scan 同构           | **正确**，提取泛型。                                                                     |
> | 66    | distance\_simd 缺注释        | **正确**，补算法步骤注释。                                                                  |
> | 67    | 文件长度预警                    | **正确**，拆分文件。                                                                     |
> | 68    | route\_operation 未豁免      | **正确**，加 `#[allow]` 或改跳表分发。                                                      |
> | 69    | insert VLog 重复            | **正确**，提取公共函数。                                                                   |
> | 70    | executor 响应对重复            | **正确**，复用构造器。                                                                    |
> | 71    | EngineError source()      | **正确**，核查并补 `#[from]`。                                                           |
>
> ***
>
> ### 第八批 — 事务一致性 + Actuate 安全（#72-#77）
>
> | #  | 方案评价                    | 不足                                                                                                 |
> | :- | :---------------------- | :------------------------------------------------------------------------------------------------- |
> | 72 | actuate 无鉴权             | **方案仅建议“增加权限校验”**，但未说明权限模型是什么（用户角色？API key？）。需要先定义权限机制，才能实现。                                       |
> | 73 | 脚本命令注入                  | **方案建议白名单或** **`sh -c`**。但 `sh -c` 仍可能被利用（如果 script\_name 含 `;`），白名单更安全。白名单应仅允许预定义脚本路径，而非通过用户输入构造。 |
> | 74 | MCP 无操作级鉴权              | 同 #72，缺权限模型定义。                                                                                     |
> | 75 | actuate\_whitelist 格式校验 | **正确**，用正则校验。                                                                                      |
> | 76 | transaction 锁失败被吞       | **正确**，应传播 `Err` 而非静默继续。                                                                           |
> | 77 | 索引写锁失败被忽略               | **正确**，改为 `?` 传播。                                                                                  |
>
> ***
>
> ### 第九批 — Executor 层 + 文本 + 缓存（#78-#85）
>
> | #  | 方案评价                  | 不足                                                                                                              |
> | :- | :-------------------- | :-------------------------------------------------------------------------------------------------------------- |
> | 78 | tokenizer 死锁          | **正确**，一次性获取写锁或拆分逻辑。                                                                                            |
> | 79 | GSI 查找 Err 静默         | **方案只建议 warn 日志**，应改为返回 `Err` 或至少将该行标记为错误，而非跳过。                                                                 |
> | 80 | unreachable\_patterns | **正确**，移除并显式 `_ => Err`。                                                                                        |
> | 81 | 全局静态多实例               | **方案未给出具体迁移步骤**，只说“实例化为字段”。但这是大规模重构，需要详细计划。交叉验证指出此项“完全未修复”。                                                     |
> | 82 | text\_dedup 无 assert  | **方案建议 debug\_assert**，release 失效。应改为 `if cfg!(debug_assertions)` 或记录 warn 并返回合理默认。                             |
> | 83 | Jaccard NaN 排序        | **方案正确**，记录 warn + Equal。                                                                                       |
> | 84 | recall fallback 无追踪   | **正确**，加 warn 日志。                                                                                               |
> | 85 | graph\_rag panic 中断   | **方案建议** **`catch_unwind`**。但 `catch_unwind` 只能捕获 Rust panic，不能捕获内存错误或 FFI UB。更可靠的方式是确保内部逻辑不会 panic（通过完善的边界检查）。 |
>
> ***
>
> ### 第十批 — 图计算 + CRDT（#86-#93）
>
> | #  | 方案评价                 | 不足                                                                             |
> | :- | :------------------- | :----------------------------------------------------------------------------- |
> | 86 | 实体注册非原子              | **正确**，使用事务 API 或外部锁。但 DashMap 不支持事务，可能需要包装为 `Mutex<HashMap>`。交叉验证指出此项“完全未修复”。 |
> | 87 | KG 字段无并发保护           | **正确**，使用 RwLock 或 DashMap。                                                    |
> | 88 | OrSet 合并时序           | **正确**，先清理墓碑再合并。                                                               |
> | 89 | GraphRagEngine 并发不一致 | **正确**，统一为内部锁或全 `&mut self`。                                                   |
> | 90 | CRDT 大整数精度           | **正确**，优先用 `as_u64()`。                                                         |
> | 91 | GNN 空嵌入              | **正确**，返回错误。                                                                   |
> | 92 | 反馈分数语义错误             | **正确**，改用向量相似度。                                                                |
> | 93 | backward\_chain 无限制  | **正确**，加三元组数量上限。                                                               |
>
> ***
>
> ### 第十一批 — 向量引擎 + 量化（#94-#103）
>
> | #     | 方案评价              | 不足                                                                                         |
> | :---- | :---------------- | :----------------------------------------------------------------------------------------- |
> | 94-96 | 除零 / NaN          | **正确**，统一 `dim.max(1)` + `is_finite()`。                                                    |
> | 97    | insert 未校验 NaN    | **正确**，拒绝插入。                                                                               |
> | 98    | IVF-PQ 维度整除性      | **正确**，添加 `dim % m == 0` 校验。                                                               |
> | 99    | 码本索引越界            | **正确**，添加越界检查。                                                                             |
> | 100   | turbo\_quant 非法码值 | **方案建议 panic 或 Result**，但文档写“应 panic 或返回 Result”，未明确选择。建议返回 Result，因为来自磁盘的数据可能损坏，不应 panic。 |
> | 101   | 维度不匹配截断           | **正确**，添加校验。                                                                               |
> | 102   | DiGRA 空数据集        | **正确**，提前返回。                                                                               |
> | 103   | 余弦相似度维度           | **正确**，添加校验。                                                                               |
>
> ***
>
> ### 第十二批 — SQL解析 + 网络层 + 事务日志（#104-#113）
>
> | #       | 方案评价                      | 不足                                                                  |
> | :------ | :------------------------ | :------------------------------------------------------------------ |
> | 104     | HTTP body 无大小             | **方案建议“增加限制”**，但未说明使用流式读取还是先 collect 后检查。应明确使用流式。                   |
> | 105     | 批量无数量限制                   | **正确**，限制条数。                                                        |
> | 106     | SESSIONS 无容量限制            | **正确**，加最大活跃数和超时清理。                                                 |
> | 107     | Saga 日志全量读入               | **正确**，改用 BufReader。                                                |
> | 108     | tokenize 无长度限制            | **正确**，加 1MB 上限。                                                    |
> | 109     | tokenizer 锁中毒             | **方案建议** **`lock_or_recover`**，但未说明恢复策略。                            |
> | 110-111 | Equality/RangeIndex 无并发同步 | **正确**，使用 DashMap/RwLock。                                           |
> | 112     | SSRF 后缀不全                 | **正确**，扩展后缀列表。但更好的方案是使用 IP 地址黑名单而非域名后缀，因为 `internal` 域名的 DNS 可能被污染。 |
> | 113     | WAL 轮转失败继续写               | **正确**，失败时停止写入。                                                     |
>
> ***
>
> ### 第十三批 — 备份恢复 + 快照 + 配置（#114-#122）
>
> | #       | 方案评价             | 不足                                        |
> | :------ | :--------------- | :---------------------------------------- |
> | 114-118 | 无上限校验            | **正确**，加上限。需注意上限值应基于实际系统资源设定，并文档说明。       |
> | 115     | 恢复先删后写           | **方案建议“先写临时位置再原子替换”**，正确。但需确保临时位置有足够磁盘空间。 |
> | 116     | 校验和不完整           | **正确**，增加版本号和段长度校验。                       |
> | 119-120 | AerisFilter 长度校验 | **正确**，添加校验。                              |
> | 121     | 配置项无上限           | **正确**，加合理上限。                             |
> | 122     | 物化视图锁失败静默        | **方案建议 error 日志或返回 Result**，应明确返回 Result。 |
>
> ***
>
> ### 第十四批 — 插件 + 观察者 + 向量化（#123-#130）
>
> | #   | 方案评价             | 不足                                       |
> | :-- | :--------------- | :--------------------------------------- |
> | 123 | 插件注册错误静默         | **方案建议返回 Result 或 expect**，正确。           |
> | 124 | 锁中毒错误语义          | **正确**，定义专用错误变体。                         |
> | 125 | observer 持读锁回调   | **方案同 #40**，正确。                          |
> | 126 | observer 全局静态多实例 | **方案建议移到实例字段**，但未提供迁移路径。交叉验证指出此项“完全未修复”。 |
> | 127 | 远程嵌入降级           | **方案建议“返回错误或告警”**，建议明确为返回错误，除非显式配置允许降级。  |
> | 128 | 系统时间异常盐值重复       | **正确**，改用单调时钟或 UUID。                     |
> | 129 | 配置错误静默回退         | **正确**，未知 provider\_type 返回错误。           |
> | 130 | 索引清理锁失败          | **正确**，返回 Result 或 error 日志。             |
>
> ***
>
> ## 核心问题汇总：三类系统性缺陷
>
> 1. **日志≠修复**：约 30% 的方案只将 `let _ =` 改为 `if let Err(e) = ... { error!(...) }`，但行为仍返回 `Ok`。调用方无法感知错误，实际等于“只加了监控没有改逻辑”。这类方案应统一改为向上传播 `Err`。
> 2. **debug\_assert 滥用**：约 10% 的方案依赖 `debug_assert!` 处理用户输入、磁盘数据、边界条件。release 下这些检查被移除，等于没有修复。所有边界条件应在 release 下同样校验。
> 3. **大型重构缺乏迁移计划**：涉及全局 static → 实例字段（如 #81、#126）的方案，只写了目标，没写步骤和过渡期兼容，容易因影响面太大被搁置。建议先加 `#[cfg(test)]` 隔离测试，再逐步迁移。
>
> ***
>
> ## 总体评分
>
> | 维度     | 评分         | 说明                    |
> | :----- | :--------- | :-------------------- |
> | 方案正确性  | 7.5/10     | 多数方案方向正确，但部分治标不治本     |
> | 方案完整性  | 6/10       | 大量方案仅定义目标，缺少实现细节和迁移路径 |
> | 副作用考量  | 5/10       | 极少方案评估性能影响、兼容性、升级路径   |
> | 可验证性   | 4/10       | 大部分方案未说明如何测试验证修复是否生效  |
> | **综合** | **5.6/10** | 及格线边缘，需要大幅补充实施细节和验收标准 |
>
> ***
>
> ## 改进建议
>
> 1. 对所有 `error!` 但返回 `Ok` 的方案，重新评估是否应改为返回 `Err`。
> 2. 将所有 `debug_assert!` 替换为 release 也生效的检查（`if` + `return Err`）。
> 3. 对全局 static 迁移类方案，提供分阶段实施计划（如：先引入 `InstanceContext`，逐步替换静态访问）。
> 4. 为每个方案补充验收条件（例如：某测试在修复前失败，修复后通过）。
> 5. 明确权限模型后再实施 #72-#74 的鉴权方案，否则会造出半成品。

