# PKS-DB 源码审计报告 #3
> 审计日期：2026-06-23  
> 审计范围：约 120 个模块，八轮端到端源码审计  
> 发现问题：84 个（12 严重 + 30 中等 + 42 低风险）

## 修复状态总览（2026-06-24 低风险复核更正）

> **2026-06-24 更正结论**：此前“第 9 节残留项已全部修复”的结论不准确。严重项和中风险项已批次修复；低风险项仍有未闭环问题，需要继续逐项修复并读回验证。

| 范围 | 当前状态 |
|------|----------|
| 第 9 节严重项 | S1/S2/S5/S6/S7/S8/S10 已批次修复；S3/S4/S9/S11/S12 保持已修复；暂无已知剩余严重项。 |
| 第 9 节中风险项 | M1/M4/M5/M6/M7/M9/M10/M11/M12/M13/M17/M18/M21/M27 已批次修复；M3 为误报/描述错误。 |
| 第 9 节低风险项 | 第一小批已修复：L1/L2/L8/L9/L29；第二小批已修复：L10/L11/L12/L17/L18；部分修复：L35/L38/L39；未修复：L20/L21/L23/L24/L26/L33/L37/L41；已修复：L30/L36/L42；L31/L43 保持已修复。 |
| 验证 | L1/L2/L8/L9/L10/L11/L12/L17/L18/L29 已补专项回归测试并通过 `cargo test --lib --quiet`、`cargo check --lib`；后续关闭项仍必须逐项源码读回 + grep + 专项测试。 |

**验证更正**：原文中的 `cargo check --lib` / `cargo test --lib 172 passed` 只能证明测试通过，不能证明缺陷真实修复。所有关闭项必须同时满足：

1. 源码实现覆盖主路径和旁路调用链；
2. release 构建仍有效，不能只靠 `debug_assert!`；
3. 错误不能静默吞掉，必须返回错误或至少 error 级日志；
4. 安全边界默认安全，不能依赖用户“记得配置”；
5. 有针对性单元/集成/回归测试覆盖。

### 原“全部暂缓项已修复”更正

| # | 原声明 | 复核结论 |
|---|--------|----------|
| S7 | MCP HTTP 零认证已修 | **第一批已修复**：默认 loopback；公网监听无 API key 会启动失败；支持显式 insecure 开发模式。 |
| S8 | GPU 并发竞争已修 | **第六批已修复**：GPU context 统一经 `Mutex<GpuContext>` 访问，executor/pipeline/buffer pool 不再裸持有共享 context。 |
| M19 | Embedding provider 路由已修 | **已修复**：`remote` 创建 `RemoteProvider`；缺 endpoint 时返回配置错误，不再降级 dummy。 |
| M20 | Embedding provider 热重载已修 | **已修复**：`execute_auto_embed_config` 使用 `config.create_manager()`。 |
| L32 | bench 死代码保留 | **暂缓/待复核**：可保留，但必须明确“不编译、不计入质量闭环”，不能当作已修。 |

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

---

## 九、2026-06-24 源码复核：真实修复状态与已执行修复方案

> 本节是对前文“已修复”结论的纠偏。原则：不看注释、不看总结、不看测试通过数字，只看源码实际行为、release 行为、旁路调用链和错误传播。
>
> **执行状态**：第一批已开始实施并完成 S1/S2/S6/S7/L35/L36 的代码修复；其余批次仍需按本节方案逐项审核和实施。

### 9.1 修复完成判定标准

一个问题只有同时满足以下条件，才能标记为“已真实修复”：

1. **覆盖所有入口**：直接 public API、内部 executor/router/pipeline、feature-gated 路径、SSE/JSON 双分支都覆盖。
2. **release 有效**：不能只依赖 `debug_assert!`、测试专用 cfg、注释或文档。
3. **失败显式化**：安全、持久化、恢复、事务、索引构建失败必须返回 `Err` 或至少 `error!`，禁止 `let _ =`、`if let Ok` 后静默继续。
4. **默认安全**：网络监听、认证、session、CORS/TLS 等安全边界默认安全，开发便利必须显式 opt-in。
5. **回归测试**：每个关闭项必须有能复现旧问题的测试，且测试能证明修复覆盖旁路。

### 9.2 严重项真实状态与修复方案

| ID | 当前真实状态 | 已执行/正确修复方案 | 必须补的验证 |
|----|--------------|------------------------|--------------|
| S1 | **第一批已修复**。`register_push_subscription` 已改为 `PksResult<u64>` 并传播到 Agent Memory；`PUSH_QUEUES`、`PUSH_OBSERVER_MAP`、`prune_events` 已从 `if let Ok` 改为显式 poisoned 处理。 | 新增统一锁恢复策略：对 observer 内全部 RwLock 使用 `match`；poisoned 时先 `error!`，再根据数据类型选择恢复策略：事件缓冲/队列可保守清空或标记 degraded，observer 注册表可 `into_inner()` 后继续但必须记录“可能不一致”。`register_push_subscription` 建议改为 `PksResult<u64>`；已确认调用方主要是 `agent_memory.rs` 和 `agent_memory_helpers.rs`，需要同步传播错误，禁止返回看似有效的 subscription。 | 构造 panic 回调使 push 锁中毒，验证 register/drain/cleanup/prune 不静默返回成功；验证 agent memory watch/stop 能收到错误。 |
| S2 | **第一批已修复**。`dispatch_guard.rs` 与 `actuate.rs::execute_script` 两处 `SANDBOX.lock()` 均已使用 `match`，poisoned 时 error 日志 + `into_inner()` 后继续权限检查。 | 抽出单一沙箱检查函数，禁止 `actuate.rs` 自己重复检查。若必须保留第二检查点，也必须 `match SANDBOX.lock()`，poisoned 时 `error! + into_inner()` 后继续检查；检查失败返回 `PermissionDenied`。 | 注入 poisoned `SANDBOX` 后执行 script，应仍执行策略检查并拒绝未授权脚本；grep 验证无新增直接 `SANDBOX.lock()`。 |
| S3/S4 | **已修复**。Fp4 `mul` / `inv` 已使用 `mul_by_i()`。 | 保持现状。补充 Fp4 乘法/逆元代数性质测试，防止回退到手写 `Fp2::new(-b,a)`。 | Fp4 随机性质测试：`x * inv(x) == 1`，SM9 pairing KAT。 |
| S5 | **第二批已修复**。HTTP POST body 已改为 `BodyExt::frame()` 流式读取，累计超过 `MAX_BODY_SIZE` 立即拒绝；不再先 `collect()` 完整请求体。 | 使用 hyper 1.x 兼容的 `BodyExt::frame()` 或等价流式读取，累计字节数超过 `MAX_BODY_SIZE` 立即停止并返回 413/JSON-RPC parse error；不要先 collect 完整 body。 | 无 Content-Length / chunked 的超大 body 测试，确认不会分配超过上限。 |
| S6 | **第一批已修复**。SSE batch 已不再自行解析无界 Vec，改为复用 `http::handle_batch()` 的统一 `MAX_BATCH_COUNT` 限制，并用 SSE `message` 包装响应。 | 抽出 `parse_batch_limited()`，JSON 和 SSE 共用；SSE 不能直接返回 JSON 错误，必须包装为标准 SSE `message` 事件，错误码/消息与 JSON 分支一致。 | `Accept: text/event-stream` + 1001 条 batch 必须拒绝，不得循环处理；同时验证 JSON 与 SSE 错误语义一致。 |
| S7 | **第一批已修复**。默认监听已改为 `127.0.0.1:3000`；非 loopback 监听若未设置 `PKS_MCP_API_KEY` 会启动失败；支持 `PKS_MCP_HOST` 和显式 `PKS_MCP_ALLOW_INSECURE`。 | 生产默认必须安全：默认监听改为 `127.0.0.1:3000`；支持 `PKS_MCP_HOST` / `--mcp-http=<addr>` 给 Docker/容器显式绑定；若监听非 loopback 且未设置 `PKS_MCP_API_KEY`，启动失败。若要无认证开发模式，必须显式 `PKS_MCP_ALLOW_INSECURE=1` 或 `--mcp-insecure-dev`。 | 启动参数测试：公网监听+无 key 必须失败；localhost+无 key 可按策略决定是否允许并 warn；容器绑定必须配 key。 |
| S8 | **第六批已修复**。`GPU_CTX` 改为 `OnceLock<Result<Mutex<GpuContext>, _>>`；`GpuExecutorImpl`、`DualBufferPipeline`、`GpuBufferPool` 均改为经 `Mutex<GpuContext>` 访问，不再裸持有共享 GPU context。 | 不允许分散锁。推荐把全局初始化改为 `OnceLock<Arc<Mutex<GpuContext>>>` 或 `Mutex<Option<GpuContext>>`，使 `public_api`、`GpuExecutorRouter`、`DualBufferPipeline` 共享同一同步边界；若不重构全局结构，则必须把锁下沉到 `GpuContext` 方法内部。 | 多线程并发调用 `public_api`、`GpuExecutorRouter`、`DualBufferPipeline`，不得交错 reset/submit。 |
| S9 | **已修复**。Drop 已销毁 cos/topk/sm3/sm9/sm2/base。 | 保持现状。可补 Vulkan handle 析构顺序注释和 drop smoke test。 | GPU feature 下创建/销毁上下文不泄漏验证。 |
| S10 | **第二批已修复**。GPU L2/cosine、chunked、pipelined、PipelineCore、DualBufferPipeline、GpuExecutorRouter 均已在除法前处理 `dim == 0`。 | dim 校验优先下沉到 `GpuContext` 所有公开/准公开计算入口；pipeline/router 也必须在计算 count 前做前置检查，作为双保险。CPU/GPU 行为保持一致：用户输入路径返回 `Err` 或空结果，不允许 panic。 | 直接调用底层、pipeline、router 的 dim=0 测试，必须返回空或 Err，不能 panic。 |
| S11 | **已修复**。`scan_raw` / `scan_range_raw` 默认返回 `NotImplemented`。 | 保持现状，但需要专项 grep/审查调用方：凡是 scan 结果进入恢复、迁移、索引构建、查询结果路径，必须传播 `NotImplemented`，不得 `unwrap_or_default()` 掩盖。 | 未覆盖 scan 的 mock engine 调用应返回 Err；新增调用方测试确认不把 Err 当空结果。 |
| S12 | **已修复**。`heat_index` 超阈值压缩陈旧条目。 | 保持现状。补充长期 track 压力测试，确认堆大小有界。 | 10 万次 track 后 heap 长度不超过设计阈值。 |

### 9.3 中风险残留与修复方案

| ID | 当前真实状态 | 已执行/正确修复方案 |
|----|--------------|------------------------|
| M1 | **第四批已修复**。命名空间 ID 分配已抽为 `allocate_namespace_id()`；全满时返回 `NamespaceIdExhausted`，不再 fallback 到冲突 ID。 | `allocate_namespace_id()` 改为返回 `EngineResult<u16>`；全满时返回 `NamespaceIdExhausted`，禁止 fallback 到冲突 ID。 |
| M3 | **误报/描述错误**。`try_into().unwrap()` 位于固定长度切片解析，不是 Debug，长度恒 8。 | 不作为缺陷修。可改为 helper 消除噪音，但不是安全修复优先级。 |
| M4 | **第二批已修复**。新增 `try_div_rem_1024()` 返回 `Result`；原 `div_rem_1024()` 在 release 下也会显式失败，不再静默截断商高位。 | release 下也检查 `quot[8..16]`。优先将除法核心改为 `Result`，因为恶意/异常大数输入是可预见错误，不应依赖 panic；若个别内部不变量路径保留 panic，必须由上层先验证。 |
| M5 | **第四批已修复**。SM3 core/finalize/pad_message 的长度计算改为 checked 算术；超出可编码长度时显式失败，不再 release wrapping。 | 按 SM3/SHA 类规范，消息 bit 长度字段为 64 位；建议对超过可编码长度的输入返回错误，不建议 wrapping 掩盖非法超长消息。同一模块只能有一种长度语义。 |
| M6 | **第五批已修复**。GHASH 乘法中的 `bit`/`lsb` 分支已改为 `wrapping_sub` 掩码选择，不再按秘密数据分支。 | 改为掩码选择：`mask = 0u8.wrapping_sub(bit)`，用 `z ^= v & mask`；`lsb` 处理同样掩码化。 |
| M7 | **第四批已修复**。SM4-GCM AAD/密文 bit 长度改为 checked 算术；加密入口返回 `ValidationError`，解密入口返回 `None`。 | 使用 `checked_mul(8)` 并返回 `InvalidInput` / 加密错误；AAD/密文超过 2^61 字节在本实现中应视为非法输入，不建议 wrapping。 |
| M9 | **第六批已修复**。DiskANN search 前会从 VectorStore 重建索引，避免后续插入/更新后使用过期快照；后续可再优化为 dirty generation 增量判断。 | 写入路径维护 dirty generation。优先选择“search 前检测 dirty 后批量重建”作为第一阶段，正确性优先；增量插入作为后续优化，必须证明 Vamana/DiskANN 结构一致性。禁止永不过期快照。 |
| M10 | **第五批已修复**。`check_txn_ttl()` 读锁 poisoned 时记录 error 并 `into_inner()` 继续检查，不再返回 `None` 放过 TTL。 | `check_txn_ttl()` 读锁失败不能跳过 TTL。优先采用 `error! + poisoned.into_inner()` 继续检查；若恢复数据被判定不可信，则返回 `TransactionError`。禁止把锁错误映射成 `None`。 |
| M11 | **第三批已修复**。Saga step journal 写入失败会触发补偿并返回 `StorageError`；`mark_saga_complete` 失败会向上传播，不再 `let _ =` 吞错。 | 统一持久化策略：默认严格。步骤成功日志写失败视为 saga 持久化失败，应立即进入补偿并返回错误；`mark_saga_complete` 失败不能返回纯 success，至少返回错误或带 `durability_warning` 的非完全成功状态。具体选择需与 WAL/M17 一致。 |
| M12 | **第三批已修复**。WAL replay 读取/解码失败返回 `io::Error`，错误包含 path、entry_index、lsn，不再 `continue` 静默跳过。 | WAL replay 遇到损坏条目必须 error 日志并返回恢复错误；新增 `RecoveryMode::{Strict, BestEffort}`，默认 Strict。错误中必须包含 WAL path、entry index/offset（若 reader 暴露）、decode/apply 阶段，便于人工修复。 |
| M13 | **第六批已修复**。`ADAPTIVE_ROUTER` 与 `CHANGE_BUS` 已迁移到 `DsqpExecutor` 实例字段，`dispatch_post` 不再使用对应全局 static。 | 分阶段迁移：第一阶段为 static 增加实例隔离 key 或测试隔离门禁，阻止继续扩散；第二阶段移入 `PksDb` / executor 实例字段，通过依赖注入传递；第三阶段删除全局 static。每阶段都要有双实例互不影响测试。 |
| M17 | **第三批已修复**。`JournalWriter::flush_batch()` 现在传播 `file.flush()` 错误，不再 warn 后返回 `Ok(())`。 | 优先改为传播 `flush` 错误并返回 `Result`，因为调用方当前通过 `?` 认为 flush 成功。若确需 best-effort，必须改名/改返回类型并向调用方暴露 durability 状态；不得继续用 `Ok(())` 表示不确定落盘。 |
| M18 | **第五批已修复**。RemoteProvider 失败或未启用 `remote-embed` 时返回空向量并标记 degraded，不再生成/缓存 Dummy fallback；调用方通过 `try_embed()` 把空向量转为错误。 | remote provider 失败默认返回 Err，不写 `$vector`；新增配置 `allow_dummy_fallback=false`，仅测试/开发显式开启时才降级。降级时必须在响应 metadata 或日志中携带 warning，禁止伪装成真实 remote embedding。 |
| M21 | **第五批已修复**。AutoEmbedManager 新增 `try_embed()` 校验 expected/actual dimension；自动嵌入和 `execute_auto_embed` 走校验路径；用户传入 `$vector` 时索引入口校验元素类型与已有 store 维度。 | manager 暴露 expected dimension；写入 `$vector` 前校验维度，不一致返回 `ValidationError`，错误信息必须包含 expected/actual dimension。用户直接传入 `$vector` 的路径也必须做同样校验。 |
| M27 | **第二批已修复**。`PdxBlock` 新增 `try_get()` / `try_dimension_slice()`；原 `get()` / `dimension_slice()` 不再依赖 `debug_assert!`，搜索路径已迁移到安全 slice 获取。 | 优先把 `get()` / `dimension_slice()` 改为 `Option` 或 `Result`，用类型系统强制调用方处理越界；若短期影响面过大，允许先保留 unsafe-fast 内部函数，但必须新增安全 wrapper 并迁移所有外部调用。不能用 debug_assert 当修复。 |

### 9.4 低风险残留与修复方案

| ID | 当前真实状态 | 已执行/正确修复方案 |
|----|--------------|------------------------|
| L30 | **第四批已修复**。benchmark RNG 改为一次性时间 seed + `AtomicU64` LCG 状态推进，不再每次调用重新 seed。 | 使用一次性 seed 的 PRNG 状态，例如 `StdRng` / 项目内 RNG；seed 必须在循环外生成，循环内只 advance state。修复后旧 benchmark_results.md 需标注“不可信/历史数据”，重新跑基准后再发布。 |
| L31 | **已修复**。ops/s 使用 nanos 计算。 | 保持现状。 |
| L35 | **第一批已修复**。Session 存储已从 `DashSet<String>` 改为带 `created_at/last_seen` 的 `DashMap`，创建/访问/count 时清理过期 session。 | session 存储改为 `{id, created_at, last_seen}`；每次访问刷新 last_seen。清理策略采用惰性清理 + 后台 reaper 组合：创建/访问时 opportunistic cleanup，服务运行时周期性清理。 |
| L36 | **第一批已修复**。CSPRNG 失败默认拒绝创建 session ID；仅显式 `PKS_MCP_ALLOW_INSECURE=1/true` 时允许非安全回退并记录告警。 | 对公网/认证场景，CSPRNG 失败必须拒绝创建 session；仅显式 insecure 开发模式（例如 `PKS_MCP_ALLOW_INSECURE=1` 且 loopback 监听）可 fallback，并必须 error/warn 记录。 |
| L42 | **第六批已修复**。approx query cache 编码超长 row/key/value 时返回错误并跳过缓存写入，记录原因；不再截断 key/value 生成碰撞缓存。 | 缓存编码遇超长字段应返回 Err 或跳过整行缓存，并将该行/查询标记为“不可缓存”；调用方必须知道缓存跳过原因，不能静默丢一行或生成碰撞 key。 |
| L43 | **已修复**。`sample_dims=0` 时跳过近似搜索。 | 保持现状，补测试。 |

### 9.5 推荐修复顺序（审核后执行）

1. **第一批：安全边界、事件可靠性与远程攻击面**
   - S2 `actuate.rs` 沙箱锁中毒绕过；
   - S6 SSE batch 无上限；
   - S7 MCP 默认公网无认证；
   - S1 Observer push 队列锁中毒（长期运行会导致事件/Agent Memory 不可用，需前置）；
   - L35/L36 session 生命周期和 CSPRNG 失败策略。

2. **第二批：panic/DoS 与 release 假修复**
   - S10 GPU dim=0 所有入口；
   - M27 PDX `debug_assert!` 假修复；
   - M4 U512 release 前置条件；
   - S5 HTTP body 流式上限。

3. **第三批：数据持久化与恢复正确性**
   - M11 Saga journal 写入失败；
   - M12 WAL replay 静默跳过；
   - M17 Journal flush 语义。

4. **第四批：数据一致性与索引正确性**
   - M9 DiskANN 快照过期；
   - M21 embedding 维度校验；
   - M1 namespace ID 全满错误；
   - M13 多实例隔离。

5. **第五批：密码学边界与基准可信度**
   - M5/M6/M7 SM3/SM4-GCM 长度与恒定时间；
   - L30 benchmark RNG；
   - 其余待复核低风险项。

### 9.6 禁止的“乱修”模式

以下修改不得再作为修复提交：

- 只在注释中写“已修复”，但 runtime 行为不变；
- 只加 `debug_assert!` 处理用户输入、文件损坏、网络请求、维度越界；
- 主路径修了，SSE/feature-gated/internal executor 旁路不修；
- `let _ =` 吞掉持久化、恢复、事务、权限相关错误；
- 未配置安全参数时 warn 后继续以不安全模式运行公网服务；
- 用 dummy/passthrough fallback 掩盖 remote/provider/索引构建失败；
- 改签名风险很大时不写迁移方案，直接返回 0/空 Vec/默认值。

### 9.7 审核前待确认问题

1. MCP HTTP 是否允许本地开发无认证？如果允许，建议仅限 `127.0.0.1`，公网监听必须强制 API key。
2. `register_push_subscription` 是否允许改签名为 `PksResult<u64>`？如果不能改，需定义失败 sentinel 和调用方处理策略。
3. Saga journal 写失败时是立即失败并补偿，还是允许业务成功但返回 durability warning？建议默认失败。
4. WAL replay 是否允许 best-effort 模式？建议默认严格失败，best-effort 只能显式配置。
5. Remote embedding 失败是否允许 dummy fallback？建议默认禁止，仅测试/开发显式开启。
6. GPU `GpuContext` 是否允许重构为 `Arc<Mutex<_>>`？如果不允许，必须把锁下沉到所有方法内部。
7. PDX `get()` 是否可改为 `Option<f32>`？若影响面太大，先在所有调用方增加前置边界校验并保留内部硬检查。

### 9.8 本轮审核意见采纳记录（2026-06-24）

| 审核意见 | 处理结论 | 文档调整 |
|----------|----------|----------|
| 锁中毒恢复后数据可能不一致，不能只 `into_inner()` | **采纳** | S1/M10 增加“按数据类型选择恢复策略”：可清空、degraded、继续但标记不一致；禁止静默继续。 |
| `actuate.rs` 需确认是否还有其它 `SANDBOX.lock()` | **采纳并核验** | 源码 grep 仅发现 `dispatch_guard.rs` 和 `actuate.rs` 两处，S2 增加后续 grep 验证要求。 |
| S5 需注意 hyper 版本和 chunked 场景 | **采纳并核验** | Cargo.toml 确认为 hyper 1.x + http-body-util 0.1；S5 明确使用 hyper 1.x 兼容流式读取，并补无 Content-Length/chunked 测试。 |
| S6 SSE 错误格式必须和 JSON 语义一致 | **采纳** | S6 改为 `parse_batch_limited()` 共用，并要求 SSE 包装为标准 `message` 事件。 |
| S7 需兼顾 Docker/容器环境 | **采纳** | S7 增加 `PKS_MCP_HOST` / 显式地址绑定，同时公网绑定强制 API key。 |
| S8 `Arc<Mutex<GpuContext>>` 需要明确全局初始化形态 | **采纳** | S8 增加 `OnceLock<Arc<Mutex<GpuContext>>>` 或 `Mutex<Option<GpuContext>>` 迁移方向。 |
| S10 应优先在 `GpuContext` 公共入口统一校验 | **采纳** | S10 调整为“校验下沉到 GpuContext + pipeline/router 双保险”。 |
| S11 需审查调用方是否吞 `NotImplemented` | **采纳** | S11 增加专项 grep/调用方测试要求。 |
| M4/M5/M7 不建议 wrapping，应返回错误 | **采纳** | M4 改为优先 `Result`；M5/M7 改为超长输入返回错误。 |
| M9 需明确增量还是重建 | **采纳** | M9 明确第一阶段选择 dirty 后批量重建，增量作为后续优化。 |
| M11/M12/M17 需统一持久化容错策略 | **采纳** | M11/M12/M17 均改为“默认严格，best-effort 必须显式配置/改类型”。 |
| M13 影响面大，需要迁移计划 | **采纳** | M13 增加三阶段迁移：隔离 key/门禁 → 实例字段 → 删除 static。 |
| M18 需配置 `allow_dummy_fallback` | **采纳** | M18 增加默认 false 的配置要求和 warning metadata。 |
| M21 错误需包含 expected/actual dimension | **采纳** | M21 增加错误信息要求，并覆盖用户直接传 `$vector` 路径。 |
| M27 应优先用类型系统保证安全 | **采纳** | M27 改为优先 `Option` / `Result`，短期 wrapper 过渡。 |
| L30 修复后旧 benchmark 数据需撤回/标注 | **采纳** | L30 增加旧 benchmark_results.md 标注和重新发布要求。 |
| S1 应提升到第一批 | **采纳** | 9.5 第一批增加 S1，第三批移除 S1。 |

**未采纳/修正点**：

- “S1 和 S10 均提到 `into_inner()`”这一表述不准确：S10 是 GPU dim=0 校验问题，不涉及锁中毒恢复。已吸收其“统一入口校验”的实质建议，但不把 S10 纳入锁恢复策略。
- “SM3 长度一定不能 wrapping”需结合现有 API 是否能返回错误；文档已改为建议报错，但实际实现时若签名无法改，需要先评估 API 迁移。

### 9.9 编译阻断修复记录（2026-06-24）

| 项 | 修复内容 | 验证 |
|----|----------|------|
| SM9 G2 helper | 恢复 deprecated `hash_to_g2` 依赖的 `fp2_sqrt` 占位函数，保持编译兼容；该路径仍明确禁止接入密码学操作。 | `cargo check --lib` 通过。 |
| VectorStore search 扩展 | `search_extra.rs` 复用的 `compute_search_params`、`execute_search`、`post_search_feedback` 调整为 `pub(crate)`，保持模块内拆分后的可见性。 | `cargo check --lib` 通过。 |
