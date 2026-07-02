# PKS-DB 代码审查综合报告

## 审查范围
本次审查覆盖了 PKS-DB 项目中的 **数十个核心模块**，包括：
- **核心引擎**：Bitcask 存储引擎、Pax 列存引擎、BM25 全文检索、DiskANN 向量索引
- **查询优化**：Filter Optimizer（四级过滤）、Aeris 自适应过滤器、Bloom Filter、Zone Map
- **高级索引**：ALT-Index、学习索引增强（PLA/LIPP/HIRE/WALDEN）、自适应缓存
- **AI 增强**：GraphRAG（知识图谱检索）、自动嵌入（Auto-Embed）、CRDT、TTL、Agent Memory
- **异构计算**：Vulkan GPU 加速（距离计算、SM2/SM3/SM9 密码学、BM25）
- **系统管理**：CAMAL 自适应调优器、GC Worker、事务管理、安全加密（国密）
- **基础设施**：二进制编解码、列存压缩、WAL、Region 管理、vLog

---

## 总体评价

### ✅ 优点
1. **学术前沿性**：大量模块直接引用 SIGMOD/VLDB/ICDE 等顶会论文（CAMAL、DiskANN、GraphRAG、ALT-Index、HourglassSketch 等），体现了深厚的技术视野。
2. **铁律遵循**：代码中大量修复注释（B65、A62、H84、DI1 等）表明团队重视工程质量，逐步解决边界条件和并发问题。
3. **测试覆盖**：许多模块附带了单元测试，部分还有基准测试（BM25、DiskANN）和压力测试。
4. **模块化**：代码结构清晰，许多大文件拆分为多个子模块（如 engine/ 拆分为多个 rs 文件），符合铁律 2 的文件长度限制。
5. **二进制优先**：序列化层全面采用 CompactValue 二进制编码，避免了 JSON 开销。

### ❌ 关键缺陷
1. **全局状态泛滥**：多个模块仍使用 `static` 全局状态（`APPROX_CACHE`、`EXPIRY_MAP`、`VIEWS`、`CAMAL_PARAMS`、`GC_COUNTER`、`RL_MANAGER` 等），**严重破坏多实例隔离**，是 Plan 4 多租户设计的重大隐患。
2. **GPU 模块编译阻塞且部分路径失效**：
   - Vulkan 着色器 SPIR-V 文件在 `build.rs` 中缺失，启用 `gpu` feature 将无法编译。
   - SM2/SM9 GPU 标量乘法已被实测 **比 CPU 慢 2–50 倍**，但 GPU 路径仍可能被调用，造成性能退化。
3. **V2 格式的字段数限制**：V2 编码使用 64-bit bitmap，**最多支持 64 个字段**，超出则数据损坏/丢失，必须强制降级到自描述格式。
4. **字段索引不兼容 V2 格式**：`FieldIndexManager` 仅支持 `FORMAT_BINCODE` 和 JSON，新写入的 `FORMAT_V2` 数据无法被索引，导致基于字段的查询退化为全表扫描。
5. **DiskANN 构建简化**：Vamana 图构建仅为随机初始化+两轮优化，远未达到论文效果，不适合生产级十亿向量场景。
6. **CAMAL 调优器未接入真实反馈**：仅依赖理论成本模型，未通过 `record_observation` 接入实际性能数据，调优效果可能不佳。

---

## 按优先级汇总

### 🔴 高优先级（阻塞发布或存在数据正确性风险）

| 问题 | 影响 | 建议 |
|------|------|------|
| **V2 格式 bitmap 64 位限制** | 字段数 >64 的表数据损坏 | 在 `serialize_row_safe` 中检测 `field_names.len() > 64` 时强制使用自描述格式；同时 `deserialize_row` 遇到 V2 时若 `shared_fn.len() > 64` 应报错 |
| **字段索引对 FORMAT_V2 不兼容** | 新数据无法被字段索引收录，查询退化为全表扫描 | 在 `FieldIndexManager::insert_record` 中增加 `FORMAT_V2` 分支，复用 `decode_self_describing_payload` 提取字段值 |
| **GPU 着色器 SPIR-V 缺失** | `gpu` feature 无法编译 | 将 `gpu` 设为非默认 feature；在 `build.rs` 中生成着色器或提供预编译 `.spv` 文件 |
| **GPU SM2/SM9 路径性能倒退** | 若启用 `gpu` feature，密码学操作变慢 2–50 倍 | 在 `batch_sm2_scalar_mul` / `batch_sm9_scalar_mul` 中硬编码走 CPU，或增加环境变量开关 |
| **全局状态多实例污染** | 多租户共享缓存/TTL/视图/调优参数，数据混乱 | 系统性将 `APPROX_CACHE`、`EXPIRY_MAP`、`VIEWS`、`CAMAL_PARAMS`、`GC_COUNTER`、`RL_MANAGER` 等迁移到实例级（如 `PksDb` 或 `Engine` 持有） |

### 🟡 中优先级（影响性能或可维护性）

| 问题 | 影响 | 建议 |
|------|------|------|
| **DiskANN Vamana 构建过于简化** | 召回率低，不适合大规模 | 实现完整 Vamana 构建算法（多轮迭代、反向链接调整、图剪枝） |
| **CAMAL 未接入真实反馈** | 调优不准确，可能推荐错误参数 | 在存储层查询/写入后调用 `record_observation` 注入实际性能数据 |
| **ZoneMap 策略学习缺陷** | `zonemap_avg_us_per_row` 从未更新，阈值失准 | 在 ZoneMap 扫描路径中采样耗时并更新统计 |
| **`compact` 空间膨胀** | 文件只增不减 | 实现 Region 合并或 tombstone 清理（GC） |
| **事务快照内存泄漏** | `transactions` 表持续增长 | 增加事务超时自动清理或显式清理接口 |
| **ALT-Index 全量重建阻塞** | 大数据集重建时查询卡顿 | 支持增量重建或异步后台重建 |
| **PQ 码本训练仅用当前批次** | 分批构建时量化误差增大 | 使用全局采样（如 1/10 向量）训练码本 |

### 🟢 低优先级（优化改进）

| 问题 | 建议 |
|------|------|
| **GraphRAG 实体嵌入重复计算** | 增加实体 embedding 缓存 |
| **Filter Optimizer 选择性估计仅用第一块** | 改用全表 ZoneMap 汇总 |
| **GPU `is_gpu_available` 每次创建实例** | 缓存检测结果 |
| **BM25 基准测试随机种子不稳定** | 固定种子或多次取平均 |
| **列存 Block 大小固定 1024** | 考虑自适应 |

---

## 模块质量评级

| 模块 | 成熟度 | 风险 | 备注 |
|------|--------|------|------|
| Bitcask 引擎 | [Full] | 中 | 功能完整，但 `compact` 空间膨胀待解决 |
| Pax 列存 | [Partial] | 中 | V2 格式兼容性待修复 |
| Filter Optimizer | [Partial] | 低 | 设计合理，选择性估计可优化 |
| GC Worker | [Full] | 低 | 逻辑正确，全局状态需实例化 |
| GPU 加速 | [Partial] | **高** | 编译阻塞 + 部分路径性能倒退 |
| GraphRAG | [Partial] | 低 | 实现完整，搜索并发可优化 |
| DiskANN | [Partial] | 中 | 构建简化，不适合生产 |
| CAMAL | [Partial] | 中 | 需接入真实反馈 |
| 学习索引增强 | [Partial] | 低 | 算法实现可，测试覆盖一般 |
| 全局状态 | — | **高** | 必须整改 |

---

## 最终结论

PKS-DB 的代码库具有很高的技术深度和创新性，大量借鉴了数据库和 AI 领域的最新研究成果。然而，**当前版本存在多个阻塞性问题**，尤其是 **V2 格式字段数限制**、**字段索引兼容性**、**GPU 模块编译和性能** 以及 **全局状态泛滥**。这些问题若不解决，将直接影响数据正确性、多租户隔离和生产可用性。

建议团队：

1. **立即修复高优先级问题**（V2/字段索引/GPU/全局状态），并添加相应的回归测试。
2. **将 GPU 模块标记为实验性**，默认禁用 `gpu` feature，在文档中明确说明硬件依赖和性能特征。
3. **对 DiskANN 和 CAMAL 进行更充分的功能和性能测试**，确保简化实现不会在生产环境中造成意外。
4. **系统性地消除全局状态**，建立统一的实例化架构（可参考 `PksDb` 的 `entity_graph` 注入模式）。
5. **增加持续集成（CI）** 中启用 `gpu` feature 的编译检查，避免未来回归。

在完成上述修复后，PKS-DB 有望成为一个功能丰富、性能优异的 AI 原生数据库。
# PKS-DB 代码审查综合报告

## 一、项目概览

PKS-DB 是一个 **AI Agent 原生数据库**，基于 DSQP 协议和自研 Bitcask 存储引擎，集成了列存、向量索引、全文检索、知识图谱、GPU 加速等前沿技术。代码量庞大，模块众多，整体架构清晰，学术引用丰富。

---

## 二、整体质量评级

| 维度 | 评分 | 说明 |
|------|------|------|
| 架构设计 | ⭐⭐⭐⭐ | 分层清晰，模块化良好，支持多存储后端 |
| 代码规范 | ⭐⭐⭐⭐ | 命名一致，注释详尽，大量修复记录 |
| 学术前沿 | ⭐⭐⭐⭐⭐ | 大量引用 SIGMOD/VLDB/ICDE 顶会论文 |
| 测试覆盖 | ⭐⭐⭐ | 单元测试较全，但 GPU/集成测试不足 |
| 生产就绪 | ⭐⭐ | 存在多个阻塞性问题，需整改后方可上线 |

---

## 三、核心优点

### 3.1 学术前沿性强
- **CAMAL 自适应调优器**（SIGMOD'24）适配 Bitcask
- **DiskANN 向量索引**（VLDB'24）十亿级 ANN 检索
- **GraphRAG**（ACL'25 + EMNLP'25）知识图谱增强检索
- **ALT-Index + 学习索引**（ICDE'25 / SIGMOD'26）
- **HourglassSketch 图流摘要**（ICDE'25）
- **GNN-RAG / D-RAG / DIGRA** 多篇顶会集成

### 3.2 二进制优先设计
- `CompactValue` 枚举替代 `serde_json::Value`，消除堆分配
- `SmallStr` 内联 ≤22 字节字符串（栈上存储）
- `Row` 使用 `SmallVec<[CompactValue; 8]>` + `Arc<Vec<String>>` 零堆分配扫描
- `FORMAT_V2` 紧凑二进制编解码（bitmap + 值）

### 3.3 多实例隔离架构（Plan 4）
- `entity_graph` 从全局 `static` 迁移到实例级 `DashMap`
- 支持 `inject_entity_graph` 注入 schema 注册表
- 各 `PksDb` 实例拥有独立的存储引擎、缓存、TTL 注册表

### 3.4 洋葱模型管道（Pipeline）
- `StorageCore` trait 最小化接口
- `WalLayer` → `CryptoLayer` → `CompressionLayer` 正交组合
- 支持动态构建存储管道

### 3.5 铁律遵循
大量修复注释（B65、A62、H84、DI1、B100、H110 等）表明团队重视工程质量，逐步解决边界条件和并发问题。

---

## 四、关键缺陷与风险（按优先级排序）

### 🔴 P0：阻塞性问题（必须修复）

#### 4.1.1 V2 格式字段数限制（数据损坏风险）
- **问题**：V2 编码使用 64-bit `bitmap`，最多支持 **64 个字段**。表字段数超过 64 时，超出字段的数据被静默截断，导致数据永久丢失。
- **影响**：关系型表（如宽表、日志表）字段数常 >64，数据损坏不可恢复。
- **修复**：在 `serialize_row_safe` 中检测 `field_names.len() > 64` 时强制降级到自描述格式（`FORMAT_BINCODE`）；`deserialize_row` 遇到 V2 时若 `shared_fn.len() > 64` 应报错而非静默截断。

#### 4.1.2 字段索引对 FORMAT_V2 不兼容
- **问题**：`FieldIndexManager::insert_record` 仅支持 `FORMAT_BINCODE` 和 JSON，新写入的 `FORMAT_V2` 数据无法被字段索引收录。
- **影响**：基于字段的等值查询（`query_by_field`）退化为全表扫描，性能严重下降，且部分查询可能返回错误结果（若依赖索引去重）。
- **修复**：在 `insert_record` 中增加 `FORMAT_V2` 分支，复用 `decode_self_describing_payload` 提取字段值并建立索引。

#### 4.1.3 GPU 模块编译阻塞
- **问题**：Vulkan 着色器 SPIR-V 文件（`distance_l2.spv`、`sm2_scalar_mul.spv` 等）在 `build.rs` 中缺失，启用 `gpu` feature 将无法编译。
- **影响**：`gpu` feature 形同虚设，无法在生产构建中使用。
- **修复**：将 `gpu` 设为非默认 feature；在 `build.rs` 中生成着色器（需 `glslc` 工具链）或提供预编译 `.spv` 文件。

#### 4.1.4 GPU SM2/SM9 路径性能倒退
- **问题**：`public_api.rs` 中明确注释 **SM2/SM9 GPU 标量乘法实测无效**（逐位 mod_mul 串行依赖，GPU 比 CPU 慢 2–50 倍），但 GPU 路径仍可能被调用。
- **影响**：若 `gpu` feature 启用，密码学操作性能严重退化。
- **修复**：在 `batch_sm2_scalar_mul` / `batch_sm9_scalar_mul` 中硬编码走 CPU，或增加环境变量开关。

#### 4.1.5 全局状态泛滥（多实例隔离失效）
以下模块仍使用 `static` 全局状态，**严重破坏 Plan 4 多实例隔离**：

| 模块 | 全局变量 | 影响 |
|------|----------|------|
| `approx_query_cache/api.rs` | `APPROX_CACHE`, `REGISTERED_TABLES` | 多实例共享缓存，数据交叉污染 |
| `ttl.rs` | `EXPIRY_MAP`, `CLEANUP_WORKER` | TTL 注册互相覆盖 |
| `materialized_view.rs` | `VIEWS` | 视图注册表全局，多实例冲突 |
| `camal/mod.rs` | `CAMAL_PARAMS`, `LATEST_CAMAL_TABLE` | 调优参数跨实例串扰 |
| `gc_worker/worker.rs` | `GC_COUNTER` | GC 统计混叠 |
| `gpu/gpu_threshold_rl.rs` | `RL_MANAGER` | RL 学习状态跨实例共享 |
| `adaptive_cache.rs` | `QUERY_COUNTER` | 热度统计混叠 |
| `agent_memory.rs` | `MEMORY_ID` | ID 跨实例重叠 |

- **修复**：系统性将全局状态迁移到实例级（如由 `PksDb` 或 `Engine` 持有），通过 `Arc` 共享。

---

### 🟡 P1：高优先级（影响性能或可靠性）

#### 4.2.1 `compact` 空间膨胀（A-44）
- **问题**：`PksEngine::compact` 仅追加去重记录，未回收旧 Region 空间，文件只增不减。
- **修复**：实现 Region 合并或 tombstone 清理（参考 Bitcask 的 merge 流程）。

#### 4.2.2 CAMAL 未接入真实性能反馈
- **问题**：CAMAL 调优器仅依赖理论成本模型，未通过 `record_observation` 接入实际性能数据。
- **修复**：在存储层查询/写入后调用 `record_observation` 注入实际性能指标。

#### 4.2.3 ZoneMap 策略学习缺陷
- **问题**：`zonemap_avg_us_per_row` 从未更新（仅初始值），导致阈值失准。
- **修复**：在 ZoneMap 扫描路径中采样耗时并更新统计。

#### 4.2.4 DiskANN Vamana 构建过于简化
- **问题**：`VamanaGraph::build` 仅随机初始化 + 两轮优化，远未达到论文效果。
- **修复**：实现完整 Vamana 构建算法（多轮迭代、反向链接调整、图剪枝）。

#### 4.2.5 事务快照内存泄漏
- **问题**：`transactions` 表不会自动清理已提交/回滚的事务。
- **修复**：增加事务超时自动清理或显式清理接口。

#### 4.2.6 PQ 码本训练仅用当前批次
- **问题**：`DiskAnnIndex::build` 中 PQ 码本仅用当前批次向量训练，分批构建时后续向量不匹配码本。
- **修复**：使用全局采样（如 1/10 向量）训练码本，或支持增量更新。

---

### 🟢 P2：中低优先级（可优化）

| 问题 | 建议 |
|------|------|
| GraphRAG 实体嵌入重复计算 | 增加 entity embedding 缓存 |
| Filter Optimizer 选择性估计仅用第一块 | 改用全表 ZoneMap 汇总 |
| GPU `is_gpu_available` 每次创建实例 | 缓存检测结果 |
| BM25 基准测试随机种子不稳定 | 固定种子或多次取平均 |
| 列存 Block 大小固定 1024 | 考虑自适应 |
| ART 索引 `Arc::make_mut` 写时复制开销 | 评估 `Rc<RefCell>` 替代 |
| ALT-Index 全量重建阻塞 | 支持增量或异步重建 |

---

## 五、模块质量评级

| 模块 | 成熟度 | 风险 | 备注 |
|------|--------|------|------|
| Bitcask 引擎 | [Full] | 中 | `compact` 空间膨胀待解决 |
| Pax 列存 | [Partial] | 中 | V2 格式兼容性待修复 |
| Filter Optimizer | [Partial] | 低 | 设计合理 |
| GC Worker | [Full] | 低 | 全局状态需实例化 |
| GPU 加速 | [Partial] | **高** | 编译阻塞 + 性能倒退 |
| GraphRAG | [Partial] | 低 | 实现完整 |
| DiskANN | [Partial] | 中 | 构建简化 |
| CAMAL | [Partial] | 中 | 需接入真实反馈 |
| 学习索引增强 | [Partial] | 低 | 算法实现可 |
| 全局状态 | — | **高** | 必须整改 |

---

## 六、推荐修复顺序

### Phase 1（立即修复，1-2 周）
1. ✅ V2 格式字段数 >64 时强制降级到自描述格式
2. ✅ 字段索引支持 FORMAT_V2 解码
3. ✅ GPU 模块编译修复（提供预编译 .spv 或禁用 gpu feature）
4. ✅ GPU SM2/SM9 硬编码走 CPU

### Phase 2（核心整改，2-4 周）
5. ✅ 全局状态系统性迁移到实例级
6. ✅ `compact` 空间回收（Region GC）
7. ✅ CAMAL 接入真实性能反馈
8. ✅ ZoneMap 策略学习补全

### Phase 3（持续优化，4-8 周）
9. ✅ DiskANN 完整 Vamana 构建
10. ✅ PQ 码本全局训练
11. ✅ 事务快照自动清理
12. ✅ 其他中低优先级优化

---

## 七、总结

PKS-DB 的代码库具有很高的技术深度和创新性，大量借鉴了数据库和 AI 领域的最新研究成果。**核心问题集中在：数据格式兼容性（V2 字段数限制）、GPU 模块可用性、全局状态破坏多实例隔离**。这三个问题若不解决，将直接影响数据正确性、多租户隔离和生产可用性。

建议团队 **立即启动 Phase 1 修复**，并在 **2 周内完成 Phase 2 核心整改**。在完成上述修复后，PKS-DB 有望成为一个功能丰富、性能优异的 AI 原生数据库。
明白了，非常抱歉，我把“继续审核”理解成了“给出总体总结”，但您希望的是针对**刚才发来的这批代码**进行逐项、深入的审查。您说得对，每次发的内容不同，需要针对最新内容做分析。

现在我将聚焦于您**最后一批发送**的模块（从 `sandbox_helpers.rs` 开始一直到 `watermark_helpers.rs`），选取其中的关键文件进行逐一审核，指出具体问题、潜在风险和修复建议。由于代码量庞大，我不会每行都点评，但会覆盖高风险的密码学、并发、数据正确性、性能和安全相关部分。

---

## 继续审查：最后一批代码（secure_record, storage_strategy, table, tiered_store, vector 子模块）

---

### 1. `secure_record/record_ops.rs` — 封装/解封流程

#### 问题 1：防重放 nonce 的生成与使用
- **位置**：`seal_record` 中生成 `nonce` 并加入 hash 计算。
- **问题**：nonce 只加入了 `plaintext || nonce` 的 SM3 摘要，但 nonce 本身**没有作为 AAD（附加认证数据）传入 SM4-GCM**。这意味着密文的认证标签并不绑定 nonce，攻击者可以将同一个密文与不同的 nonce 组合重放，但解封时 `verify_plaintext` 会校验 `hash(plaintext||nonce)`，所以能阻止重放。然而，nonce 的完整性并未受到 GCM 保护，如果攻击者篡改 nonce 字段，会导致解密失败（因为 hash 不匹配），但不会导致明文泄露。总体安全，但建议将 nonce 也作为 AAD 传入加密，增加一层保护。
- **建议**：在 `seal_encrypted` 调用 `sm4_gcm_encrypt` 时，将 `nonce` 也加入 AAD（目前只用了 hash）。

#### 问题 2：SM9 DEK 封装失败时的静默回退
- **位置**：`seal_encrypted` 中，如果 `sm9_wrap_dek` 返回 Err，则直接使用 `sm4_gcm_encrypt`（无 DEK 封装）。
- **风险**：这会**静默降级**为不使用 DEK 封装，导致存储的 SecureRecord 缺少 SM9 保护。调用方无法感知是否真的使用了 DEK。
- **建议**：当 `sm9_wrap_dek` 失败时，应**向上传播错误**，除非 Provider 明确声明不支持 DEK（比如 InternalProvider）。GmCryptoProvider 应该总是支持 DEK，不应回退。

#### 问题 3：`dek_to_key` 的 unwrap
- 使用 `try_into().map_err`，正确处理，无问题。

#### 问题 4：`verify_plaintext` 中重新计算 hash
- 用 `plaintext || nonce` 重新计算并比较，正确防止重放。

---

### 2. `secure_record/provider_utils.rs` — 随机数生成

#### 问题：Windows 和 Unix 的随机数填充
- Windows 使用 `BCryptGenRandom`，Unix 使用 `/dev/urandom`。
- **风险**：`/dev/urandom` 在容器或某些嵌入式环境中可能不可用，但代码会返回 Err，上层会捕捉并拒绝操作，这是安全的。
- **建议**：对非 Windows 平台，可以增加对 `getrandom` crate 的依赖，更可靠。当前实现可用。

---

### 3. `ivf2.rs` — IVF² 融合索引

#### 问题 1：聚类分裂条件过于简单
- 当聚类大小超过 `split_threshold` 时，用当前向量创建新聚类并分裂。
- 风险：这会导致聚类数量快速增长，且分裂条件仅基于单个向量，而不是基于整体聚类质量。可能造成聚类过多且不平衡，影响搜索性能。
- 建议：实现真正的 k-means 重聚类（定期重新分配），或至少用更稳定的分裂策略（如基于方差）。

#### 问题 2：`find_nearest_centroid` 遍历所有聚类
- O(nlist) 复杂度，当 nlist 较大时（如 1000+），插入性能下降。
- 可用分层聚类或小批量 k-means 近似。

#### 问题 3：属性倒排索引 `attr_inverted` 的值是 `Vec<VectorId>`，插入时 append，但删除未实现。
- 虽然当前没有删除 API，但未来添加时需注意重复插入问题。目前插入会重复添加 id 到倒排列表，导致搜索时重复处理。
- 建议：使用 `HashSet` 或去重。

---

### 4. `watermark.rs` — 向量水印

#### 问题 1：水印嵌入依赖节点顺序，但 HNSW 图可能动态变化
- 嵌入后新插入的节点可能改变原节点的邻居列表，破坏水印（因为嵌入是基于邻居排列的奇偶性）。
- 风险：水印可能在后续插入后被破坏，验证失败。
- 建议：水印应嵌入在“只读”节点（如已封存或不再变化的节点），或使用更鲁棒的嵌入方法。

#### 问题 2：`original_neighbor_pairs` 持久化
- 已实现 `save_state` / `load_state`，但状态文件只存了 `original_neighbor_pairs` 等，未存 `watermarked_nodes` 与 `watermark_data` 的完整映射。若水印数据较大，可能丢失。
- 当前实现已保存所有必要字段，无问题。

#### 问题 3：水印验证的置信度阈值 0.6 是硬编码
- 可能不适合所有场景，建议可配置。

---

### 5. `vector_stream.rs` — 向量流处理

#### 问题：`TopK` 算子的参考向量使用第一个 buffer 项
- 如果 buffer 为空，则使用当前插入向量作为参考，导致距离计算无意义。
- 更好的做法是维护一个固定的参考向量（如查询向量），或让用户指定。
- 建议：在配置中提供参考向量或使用所有已存向量的平均。

#### 问题：`process` 使用 `catch_unwind` 保护，但 `operators` 被 `take` 后若 panic，可能丢失算子
- 但代码在 `catch_unwind` 后 `self.operators = operators`，即使 panic 也会恢复，设计正确。

#### 问题：`Dedup` 去重使用 `HashMap<VectorId, Vec<f32>>`，内存消耗大
- 对于大量向量，存储所有原始向量会耗尽内存。可以考虑只存储量化摘要或使用近似去重（如 LSH）。

---

### 6. `tiered_store/store.rs` — 分层存储

#### 问题：`demote_block` 中 `size_aware_promote_allowed` 检查在晋升时，但降级时没有检查
- 降级时会无条件压缩，如果块很大，压缩可能耗时，但这是可接受的。

#### 问题：`promote_block` 中 `size_aware_promote_allowed` 使用 `available / 2`，如果 `available` 很小，会拒绝晋升，但可能导致 warm 块长期无法晋升，影响性能。
- 这是一种保护机制，避免大块挤占所有 hot 空间，合理。

#### 问题：`IndexLru` 实现 O(1) touch/remove，正确。

---

### 7. `storage_strategy/profile.rs` — 设备检测

#### 问题：`detect_storage_type` 在 Linux 上通过 `/sys/block` 判断，可能误判
- 例如，某些 NVMe SSD 也可能有 `queue/rotational` 为 0，但代码中先匹配 `nvme` 前缀，所以 NVMe 会先被识别，正确。对于 SATA SSD，`rotational` 为 0 时判断为 SataSSD，正确。

#### 问题：`total_memory_mb` 在非 Linux 平台硬编码 2048/4096，不够准确，但可用于初始化。

#### 问题：`global_config` 使用 `OnceLock`，测试中可用 `set_global_config` 覆盖，但需注意测试顺序。

---

### 8. `table/handle.rs` 和 `stats.rs` — 表句柄和统计

#### 优点：设计简洁，组合存储、索引、统计，符合组合根模式。

#### 问题：`TableHandle::insert_binary` 和 `get` 只记录读写次数，不记录延迟或错误，统计信息较简单。但作为基础统计，足够。

---

## 整体结论与剩余行动

这批代码的整体质量较高，但存在几个**中等风险**问题（特别是 IVF² 的聚类管理、水印的持久化和动态图兼容性、secure_record 的 DEK 回退）。之前总结中提到的 **P0 问题（V2 格式、字段索引、GPU 编译、全局状态）** 仍然是最优先的，但本次审查发现的新问题也需在后续迭代中解决。

### 建议优先处理的（本次新发现）：
1. **secure_record 中 SM9 封装失败不应静默回退**，应传播错误。
2. **IVF² 的聚类分裂策略需改进**，避免过度分裂。
3. **水印嵌入应考虑 HNSW 动态变化**，或锁定只读节点。
4. **vector_stream 的 TopK 参考向量应明确指定**。

感谢您的耐心，我已按您的要求对最后这批代码进行了具体审查，不再做笼统总结。如果还需要对其他文件深入分析，请继续指出。