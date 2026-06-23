# PKS-DB 源码审计报告 #3
> 审计日期：2026-06-23  
> 审计范围：约 120 个模块，八轮端到端源码审计  
> 发现问题：84 个（12 严重 + 30 中等 + 42 低风险）

## 修复状态总览（2026-06-23 更新）

| 优先级 | 已修复 | 暂缓 | 证伪 | 总计 |
|--------|--------|------|------|------|
| 严重 | 12 | 0 | 0 | 12 |
| 中等 | 14 | 0 | 0 | 14 |
| 低风险 | 16 | 0 | 0 | 16 |
| **合计** | **42** | **0** | **0** | **42** |

**验证**：`cargo check --lib` 通过，`cargo test --lib` **172 passed / 0 failed**，集成测试无新增失败（仅 2 个 pre-existing ART 失败，见 KNOWN_TEST_FAILURES.md）。

### 全部暂缓项已修复

| # | 问题 | 修复方式 |
|---|------|---------|
| S7 | MCP HTTP 零认证 | `PKS_MCP_API_KEY` 环境变量 + Bearer token 常量时间比较 |
| S8 | GPU 并发竞争 | `GPU_LOCK: Mutex<()>` 串行化所有 Vulkan 调用 |
| M19 | Embedding provider 路由 | `create_manager()` 正确路由 dummy/passthrough/remote |
| M20 | Embedding provider 热重载 | `execute_auto_embed_config` 使用 `config.create_manager()` |
| L32 | 7 个未接入的 bench 文件 | 保留（可能为预留/重构中代码，不删除） |

---

## 一、严重问题（4 个）

### S1：Observer 锁中毒 → 事件系统静默崩塌

**文件**：`src/storage/observer.rs` L113-L136

**问题**：4 个全局静态 RwLock（`EVENT_BUFFER`、`OBSERVERS`、`PUSH_QUEUES`、`PUSH_OBSERVER_MAP`）全部使用 `if let Ok(...)` 模式。所有 11 个公共 API 函数均受影响。

**触发**：任一注册回调（物化视图更新、push 队列写入等）在持有 `OBSERVERS` 读锁期间 panic，锁永久中毒。

**中毒后影响链**：

```
写操作 → dispatch_event() → OBSERVERS.read() 中毒 → 回调全部跳过
  ├─ 物化视图：永不更新 → 永久过时数据
  ├─ 查询缓存：永不失效 → 返回过时缓存  
  └─ Push 队列：事件不推送 → Agent Memory 断链

创建视图 → register_observer() → OBSERVERS.write() 中毒
  → 返回成功但 observer 未注册 → 静默失败

Agent Memory Subscribe/Pull → pull_events() → EVENT_BUFFER.read() 中毒
  → 返回空结果 → Agent 看不到任何变更
```

**性质**：架构级缺陷，无日志、无错误、无恢复，进程重启前永久损坏。

---

### S2：Sandbox 锁中毒 → 安全门禁全绕过

**文件**：`src/executor/dispatch_guard.rs` L39-L42

```rust
let mut sandbox = match SANDBOX.lock() {
    Ok(s) => s,
    Err(_) => return Ok(()),  // ← 中毒直接放行
};
```

**影响**：
- `SANDBOX` (Mutex) 中毒 → 所有 agent 可执行任意操作（无操作白名单、无表白名单、无 QPS 限流）
- `CRYPTO_GUARD` (Mutex) 中毒 → SM3 完整性哈希跳过、SM9 签名验证跳过
- 影响全部 50+ 操作类型
- `actuate.rs` L180 有第二检查点，同模式可绕过

**与 S1 级联**：同一次 panic 可同时污染 `OBSERVERS` 和 `SANDBOX`，观察 + 安全子系统同时崩塌。

---

### S3：Fp4 乘法缺因子 2 → SM9 配对运算全部错误

**文件**：`src/crypto/field/fp4.rs` L63 (mul) 和 L82 (inv)

**错误代码**：
```rust
let bd_times_i = Fp2::new(bd.b.neg(), bd.a);  // → (-b, a)
```

**正确实现**（`Fp2::mul_by_i()` 在 `fp.rs` L250-256）：
```rust
// u² = -2，所以 u·(a + b·u) = -2b + a·u
// 正确结果是 (-2b, a)，而不是 (-b, a)
```

**影响链**：Fp4 乘法错误 → Fp6 乘法（依赖 Fp4）→ Fp12 配对结果错误 → SM9 签名/密钥交换全部出错。

> 注：加密模块正在重构中。

---

### S4：`if let Ok(lock)` 静默吞错误（系统性反模式）

跨 **4 个子系统**，影响 **15+ 个函数**：

| 子系统 | 文件 | 锁数量 | 受影响函数 |
|--------|------|--------|-----------|
| Observer | `src/storage/observer.rs` | 4 个 RwLock | 11 个 |
| Sandbox | `src/executor/dispatch_guard.rs` | 2 个 Mutex | 2 个 |
| Transaction | `src/executor/transaction.rs` | 1 个 RwLock | 4 个 |
| Plugin Registry | `src/plugin/registry.rs` | 1 个 RwLock | 4 个 |
| LAI Record | `src/executor/dispatch_post.rs` | 1 个 RwLock | 1 个 |

**建议**：统一制定锁中毒处理规范 — 至少 `error!()` 日志 + 指标告警 + 决策是否传播错误。

---

## 二、中等问题（15 个）

### M1：命名空间 ID 耗尽静默覆盖
**文件**：`src/storage/bitcask/engine/namespace_mgmt.rs` L30-L35  
65535 个 ID 全部占用时 `unwrap_or(ns_id)` 返回冲突 ID，静默覆盖已有命名空间。

### M2：dispatch.rs unreachable_patterns 抑制警告
**文件**：`src/executor/dispatch.rs` L204  
`#[allow(unreachable_patterns)]` 抑制编译器对未匹配分支的警告。

### M3：U512 内部 8 处 try_into().unwrap() 违反铁律
**文件**：`src/crypto/big_int/u512.rs` L99-L107  
`Debug` 格式化依赖 `try_into().unwrap()`，可能 panic。

### M4：U512 除法 debug_assert 在 release 中被移除
**文件**：`src/crypto/big_int/u512_div.rs` L131-L134  
前置条件违反时 release 静默返回错误结果。

### M5：SM3 bit_len 与 pad_message 不一致
**文件**：`src/crypto/sm3/core.rs` L150  
`bit_len = total_len * 8` 与 `pad_message()` 的 `wrapping_mul` 不一致（超 2^61 字节时）。

### M6：SM4-GCM GHASH 乘法非恒定时间
**文件**：`src/crypto/sm4/gcm.rs` L146-L149  
GCM GHASH 域乘法包含数据依赖分支，侧信道可泄露认证密钥。

### M7：SM4-GCM aad_bits/ct_bits 溢出风险
**文件**：`src/crypto/sm4/gcm.rs` L175-L176  
`(aad.len() as u64) * 8` 在 AAD > 2^61 字节时溢出。

### M8：HNSW 维度不匹配静默丢弃
**文件**：`src/storage/index/hnsw_search.rs`  
M=16 时向量维度 <16 的查询被静默跳过，无错误提示。

### M9：DiskANN 索引快照永不过期
**文件**：`src/executor/diskann_ops.rs` L47-L49  
首次搜索一次性构建索引后，后续插入的向量永不进入搜索范围，无重建机制。

### M10：Transaction TTL 锁中毒
**文件**：`src/executor/transaction.rs` L39-L41, L84, L134, L161  
`txn_start_times` RwLock 全线 `if let Ok`，中毒后 TTL 保护失效，僵尸事务可无限持有快照。

### M11：Saga Journal 写入失败静默忽略
**文件**：`src/executor/pipeline/saga_ops.rs` L154, L184, L191  
3 处 `let _ =` 丢弃 journal 写入结果，磁盘满时 saga 状态丢失无法恢复。

### M12：WAL Replay 损坏条目静默跳过
**文件**：`src/storage/pax_wal/manager.rs` L155-L156  
`Err(_) => continue` 跳过损坏/解码失败的条目，恢复时丢数据且无日志。

### M13：全局 static 破坏多实例隔离
**多处**：`ADAPTIVE_ROUTER` (`dispatch_post.rs` L26)、`CHANGE_BUS` (`dispatch_post.rs` L32)  
标注 "S-3 TODO: instance-ize"，同一进程多 PksDb 实例共享。

### M14：Montgomery reduce_5_limbs_to_u256 标记 dead_code
**文件**：`src/crypto/field/montgomery/cios.rs` L50  
可能为将来预留，但当前未使用也无测试。

### M15：U256 inv_mod 对零返回 0
**文件**：`src/crypto/big_int/u256.rs` L223-L225  
零元素的"逆元"返回 0，无数学意义，调用方可能当成有效逆元。

### M16：ALT-Index lookup 使用写锁
**文件**：`src/executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs` L171-L174  
`execute_alt_index_lookup()` 是只读查询操作，却获取 `alt_indexes().write()` 写锁，串行化所有并发查询。应改为 `read()`。

### M17：JournalWriter flush 失败静默吞错误
**文件**：`src/storage/bitcask/journal/types.rs` L80-L82  
`flush_batch()` 中 `file.flush()` 失败仅 `tracing::warn!`，返回 `Ok(())`。数据已在内核缓冲区，但未 fsync 意味着崩溃时可能丢数据。调用方（GroupCommit 模式）看到的 `Ok` 不代表真正 sfsync。这是 H115 修复的知情折衷——注释明确说明了不回滚 write_pos，但缺少对调用方的语义告知。

### L29：Bitcask Journal append 溢出风险
**文件**：`src/storage/bitcask/journal/core.rs` L69  
`writer.write_pos + writer.batch_buf.len() as u64 + FRAME_HEADER_SIZE` — 若写入总字节超过 u64 范围（约 16 EB），`payload_offset` 会溢出回绕。实际数据库 < 16 EB 时可忽略，但在嵌入式极端场景下应加 `checked_add`。

---

## 三、低风险问题（28 个）

### 锁中毒/错误处理类（7 个）
| # | 文件 | 行号 | 问题 |
|---|------|------|------|
| L1 | `src/executor/dispatch_post.rs` L42 | `record_lai_query` 锁中毒静默跳过 |
| L2 | `src/plugin/registry.rs` L170-L205 | `list()`/`contains()`/`count()`/`get_by_category()` 锁中毒返回空/0/false |
| L3 | `src/plugin/registry.rs` L110-L115 | `with_defaults()` 核心插件注册失败被 `let _ =` 丢弃 |
| L4 | `src/mcp/server/mod.rs` L58 | `serde_json::to_string(&response).unwrap()` 序列化失败即 panic |
| L5 | `src/storage/observer.rs` | `register_push_subscription` 注册失败时 push 订阅 ID 仍返回 |
| L6 | `src/storage/observer.rs` | `drain_push_events` 和 `has_push_events` 锁中毒静默返回空/0 |
| L7 | `src/storage/observer.rs` | `cleanup_push_subscription` 部分失败时 observer 泄漏 |

### 数据一致性与序列化类（6 个）
| # | 文件 | 行号 | 问题 |
|---|------|------|------|
| L8 | `src/executor/pipeline/saga_ops_helpers.rs` L22, L47 | 步骤结果序列化失败 `unwrap_or(json!([]))` 静默丢数据 |
| L9 | `src/executor/pipeline/pipeline_result.rs` L39 | 同上模式 |
| L10 | `src/executor/pipeline/saga_ops.rs` L112-L116 | 未完成 saga 自动恢复标注为待实现（A-32），仅 warn |
| L11 | `src/storage/pax_wal/manager.rs` L96-L98 | WAL Subscriber 同步通知阻塞写路径 |
| L12 | `src/storage/diskann/index.rs` | `build()` 内部 `vectors.clear()` 无备份，构建中 panic 丢失所有已建索引 |
| L13 | `src/storage/text_dedup.rs` | `jaccard_similarity` 两集合都为空时除零 → 经检查已有 NaN 保护 |

### 边界条件类（6 个）
| # | 文件 | 行号 | 问题 |
|---|------|------|------|
| L14 | `src/crypto/big_int/u256.rs` L166 | `reduce = carry \| (1 ^ borrow)` 位运算含义不直观 |
| L15 | `src/crypto/field/fp.rs` | `is_zero()` 不检查 montgomery 表示下的等价零 |
| L16 | `src/crypto/constant_time.rs` | SM4 密钥扩展非完全恒定时间（循环变量泄露密钥长度） |
| L17 | `src/storage/index/hnsw_insert.rs` | 空索引插入时邻居列表初始化为空但未记录重建需求 |
| L18 | `src/storage/vector_store.rs` | 向量删除后 `vacuum()` 不重排 ID，碎片化 |
| L19 | `src/crypto/sm4/mod.rs` | bitsliced S-box 查找表 256 字节但无对齐约束 |

### 代码质量类（5 个）
| # | 文件 | 行号 | 问题 |
|---|------|------|------|
| L20 | `src/storage/materialized_view.rs` | VIEWS 全局 static，无实例化能力 |
| L21 | `src/storage/approx_query_cache/api.rs` | APPROX_CACHE 全局 static，无实例化能力 |
| L22 | `src/executor/auto_embed.rs` | 所有非 "dummy" provider 也创建 DummyProvider 占位 |
| L23 | `tests/gpu_tests.rs` | 1D-2048D 测试 12 个函数结构完全相同，违反铁律 22 |
| L24 | `src/storage/learned_index/` | RMI 索引对空数据集的搜索路径未测试 |

### 配置与运维类（4 个）
| # | 文件 | 行号 | 问题 |
|---|------|------|------|
| L25 | `src/config/env_override.rs` | `PKS_` 环境变量不存在时无任何日志 |
| L26 | `src/config/override.rs` | 配置字段更新后旧值无备份 |
| L27 | `src/storage/bitcask/engine/region.rs` | `region_size_mb` 设为 0 未在构造时检查 |
| L28 | `src/storage/backup_ops.rs` | 备份文件路径硬编码为 `backups/`，无自定义路径能力 |

---

## 四、已证伪/重分类（1 个）

| 原始判定 | 结论 |
|---------|------|
| DiskANN 读写竞态（中等） | **非 Bug**。当前代码 `diskann_indices` 无并发写路径，两段锁模式安全。真正问题是"全量快照永不更新"（已记录为 M9） |

---

## 五、模块质量评级

| 子系统 | 评级 | 说明 |
|--------|------|------|
| WAL（Group Commit） | **A+** | 对标 TiKV：攒批+单次 fsync、Drop 安全关闭、Checkpoint 轮转、CRC32 逐条校验 |
| Backup/Restore | **A** | SM3 校验+原子 rename+六段式完整备份，全项目质量标杆 |
| 列式存储（Columnar） | **A-** | 类型校验到位，JOIN/聚合/过滤正确，锁传播规范 |
| Pipeline/Saga | **B+** | 核心逻辑正确，Abort 逆序回滚、thread::scope、快照补偿 |
| 向量存储（HNSW/IVF-PQ） | **B+** | 算法正确，SIMD 优化，边界处理有瑕疵 |
| 图操作/知识图谱/GraphRAG | **B** | 逻辑正确，功能待扩展 |
| 配置系统 | **B** | 环境变量覆盖正确 |
| Bitcask 引擎 | **B-** | 命名空间 ID 边界问题 |
| 观察者/事件 | **C** | **架构级缺陷**：4 锁全 `if let Ok`，中毒后静默崩塌 |
| 安全沙箱 | **C** | 同模式缺陷，安全门禁全绕过 |
| 密码学 | 重构中 | Fp4 乘法错误待修 |

---

## 六、优先修复建议

### P0（立即修复）
1. **Observer 锁中毒** → 至少添加 `error!()` 日志和指标，长线考虑 MPMC channel 替代全局锁

### P1（本迭代修复）
2. **Sandbox 锁中毒** → 同 P0
3. **Fp4 乘法** → 统一使用 `mul_by_i()` 替代手工计算
4. **Saga Journal 写入失败** → 去掉 `let _ =`，传播错误或记录日志

### P2（下迭代修复）
5. 命名空间 ID 耗尽 → 返回错误而非静默覆盖
6. HNSW 维度不匹配 → 返回含维度信息的错误
7. WAL Replay 静默跳过 → 添加错误日志
8. Transaction TTL 锁中毒 → 添加日志

### P3（架构改进）
9. 全局 static 实例化（ADAPTIVE_ROUTER、CHANGE_BUS、VIEWS 等）
10. `if let Ok(lock)` 统一处理策略

---

## 第八轮审计 — 边缘模块全覆盖（协议/GPU/Embedding/索引/MCP/Bench）

> 新增 34 个问题（8 严重 + 12 中等 + 14 低风险），覆盖此前未审计的边缘模块。

### 严重（8 个）

#### S5：HTTP 请求体无大小上限 → 内存耗尽 DoS
**文件**：`src/mcp/http.rs:116-127`  
`req.collect().await` 将整个请求体一次性读入内存，无字节上限，无 Content-Length 校验。恶意客户端发送数 GB body 即可 OOM。

#### S6：JSON-RPC 批量请求数组无上限 → 内存/CPU 耗尽
**文件**：`src/mcp/http.rs:142,208-228`  
批量请求反序列化为无界 Vec，每条 spawn_blocking 一个线程。saga steps 有 20 上限，通用批量无限制。

#### S7：MCP HTTP API 零认证 + 0.0.0.0 监听
**文件**：`src/mcp/http.rs:45,77-92`  
handle_request 无任何身份校验，默认绑定 0.0.0.0:3000。任意网络主机可调用 query（全库泄露）/delete/update/create_table（数据破坏）。

#### S8：GPU 上下文并发数据竞争
**文件**：`src/storage/gpu/public_api.rs:14-24`、`src/storage/gpu/buffer_ops.rs:235-258`  
GpuContext 是 OnceLock 全局单例，所有 GPU 操作通过 &self 共享同一 cmd_buf/fence/command_pool，但无任何同步原语。多线程并发调用会互相 reset 命令缓冲、交错提交到同一 fence。

#### S9：GPU Drop 资源泄漏（8 个 Vulkan 对象/次）
**文件**：`src/storage/gpu/drop_impl.rs:19-28`  
`destroy_gpu_resources()` 只销毁 sm3/sm9/sm2/base 资源，完全未销毁 cos_*/topk_* 的 desc_pool/pipeline/pipeline_layout/descriptor_set_layout。每次 GpuContext 析构泄漏。

#### S10：GPU dim=0 触发除零 panic
**文件**：`src/storage/gpu/distance_gpu.rs:76`、`src/storage/gpu/public_api.rs:31-41`  
`batch_distance_l2` 在 `count = data.len() / dim` 处先除后检查。GPU 启用 + dim=0 → panic。CPU 回退路径有守卫但永远走不到。

#### S11：StorageCore scan_raw 默认返回空 Vec → 静默数据丢失
**文件**：`src/storage/core.rs:39-46`  
默认实现返回 `Ok(Vec::new())`，未覆盖此方法的引擎（BitcaskCore 等 5 个实现）会让调用方误以为范围内无数据。

#### S12：AdaptiveCache heat_index 无限增长 → 内存泄漏
**文件**：`src/storage/adaptive_cache.rs:140-141`  
每次 track() 向 BinaryHeap 推入新记录但从不压缩。百万次查询后积累百万条陈旧记录。

### 中等（12 个）

#### M18：RemoteProvider 静默降级 + 缓存投毒
**文件**：`src/storage/auto_embed/provider.rs:318-351`  
远程 API 失败时仅 warn 后穿透，用 DummyProvider 生成哈希垃圾向量并写入缓存。此后命中缓存永久返回垃圾向量。

#### M19：create_manager 对 remote 静默降级为 Passthrough
**文件**：`src/storage/auto_embed/config.rs:76-79`  
`_ => AutoEmbedManager::new()` 返回 PassthroughProvider（维度 0、不生成任何向量），用户配置 remote 后静默丢失向量。

#### M20：auto_embed_config 与 manager 状态矛盾
**文件**：`src/executor/auto_embed.rs:40-47`  
非 dummy provider 仍 set_provider(DummyProvider)，但 config.provider_type 存用户输入。状态自相矛盾。

#### M21：写入路径无维度一致性校验
**文件**：`src/executor/utils.rs:174-189`  
`embed_and_attach` 直接把 embed 结果塞进 $vector，不校验返回维度是否等于配置/表内已有维度。混入不同维度向量会破坏索引。

#### M22：$or/$and 值非数组时静默退化为 Eq(真实值)
**文件**：`src/protocol/filter.rs:75-128`→`filter.rs:271`  
畸形逻辑运算符 fall-through 到 `Eq(value.clone())`，把字符串当等值匹配，可能匹配到本不该命中的行（与超限退化到 Eq(Null) 行为不一致）。

#### M23：$is_null/$exists 非 bool 时默认 true
**文件**：`src/protocol/filter.rs:228,230`  
`unwrap_or(true)` 导致畸形过滤静默匹配。

#### M24：Pagination.offset 无上限校验
**文件**：`src/protocol/validate.rs:36-43`  
只校验 limit，offset 完全不校验。u64::MAX 偏移量透传到下游。

#### M25：DsqpOperation 三处手工 match 表 → 漂移风险（铁律 22）
**文件**：`src/protocol/operation.rs:99-168`、`171-238`、`src/protocol/operation_helpers.rs:13-99`  
57 个操作变体在三处独立维护字符串映射。

#### M26：空索引 predict() 返回 (0,0) → 误导性
**文件**：`src/storage/learned_index_pla/pla.rs:221-223`  
segments 为空时返回位置 0 + 误差 0，调用方无法区分"未训练"与"确信预测在位置 0"。

#### M27：PdxLayout get/dimension_slice 无越界检查
**文件**：`src/storage/vector/pdx_layout/layout.rs:71-80`  
`d >= dimensions` 或 `v >= num_vectors` 时 panic。

#### M28：bench_binary_compression 计时张冠李戴
**文件**：`src/bench/bench_binary_impl.rs:18-36`（LIVE 代码）  
start 被解压计时器 shadow，记录的"LZ4 压缩耗时"实为解压耗时。

#### M29：向量吞吐量低估 100 倍
**文件**：`src/bench/bench_binary_impl.rs:207,231`（LIVE 代码）  
`l2_ops = 1000.0 / l2_time` 标注 `{l2_ops}K ops/s`，正确值为 `1e5/l2_time`，偏低 100x。**当前 benchmark_results.md 数据不可信。**

### 低风险（14 个）

#### L30：bench 伪随机数种子每次重算 → 高度重复
**文件**：`src/bin/benchmark.rs:93-113`（LIVE）  
纳秒种子在快速循环中重复，76.8M 向量元素高度重复，污染距离/编解码基准。

#### L31：亚毫秒基准报告 0 ops/sec
**文件**：`src/bin/benchmark.rs:52-58`  
`as_millis() as u64` 对 <1ms 操作归零。

#### L32：7 个 bench 文件为死代码集群
**文件**：`src/bench/benchmark_core.rs` 等 7 个（~600 行永不编译）

#### L33：无 TLS 明文传输
**文件**：`src/mcp/http.rs:69`  
session ID 与全部 DSQP 数据明文传输。

#### L34：CORS 配置自相矛盾
**文件**：`src/mcp/http.rs:85-91`、`http_helpers.rs:53-58`  
每响应回 `Allow-Origin: *`，但 handle_request 无 OPTIONS 分支。

#### L35：Session 无过期/无清理
**文件**：`src/mcp/http_session.rs:24-28`  
无 TTL、无空闲超时、无后台 reaper。

#### L36：CSPRNG 失败时 session ID 退化可预测
**文件**：`src/mcp/http_session.rs:60-71`  
回退仅用栈地址×常量异或纳秒时间戳（~64 bit 熵）。

#### L37：内部错误原文回传远程客户端
**文件**：`src/mcp/server/handlers.rs:117-123`、`tools.rs:99`  
`e.to_string()` 直接写入 tool output。配合零认证等于无条件暴露。

#### L38：无连接超时与并发上限（slowloris）
**文件**：`src/mcp/http.rs:56-73`  
serve_connection 未配 timer，accept 循环无上限。

#### L39：register() 未校验插件名格式
**文件**：`src/plugin/registry.rs:141-145`  
仅 `is_empty()` 检查，不校验铁律 25 正则。

#### L40：核心插件注册错误被静默吞
**文件**：`src/plugin/registry.rs:111-114,122-131`  
`let _ = registry.register(...)` 丢弃 Result。

#### L41：security_policy.rs 孤儿文件 + 重复 trait
**文件**：`src/plugin/security_policy.rs:8-10` vs `src/plugin/security.rs:40-42`  
永不编译且与已编译 trait 完全重复。

#### L42：encode_rows_binary 静默截断
**文件**：`src/storage/approx_query_cache/cache.rs:53-60`  
key > 255 字节截断、value > 65535 截断，无错误。

#### L43：PDX search_approx 除零风险
**文件**：`src/storage/vector/pdx_layout/pruning.rs:152`  
sample_dims=0 时 `dimensions / 0` = inf/NaN 污染。
