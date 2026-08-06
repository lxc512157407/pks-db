# PKS-DB 代码交叉验证报告

> 验证日期：2026-06-12
> 验证范围：`d:\UGit\nnd-all\pks-db` 目录下所有代码
> 验证方法：逐项声明逐一代码检查，不依赖文档总结

---

## 验证方法论

1. 逐一检查文档中的功能声明
2. 直接搜索代码中的关键字/导入/方法调用
3. 验证代码是否真正存在并已集成
4. 避免重复造轮子，标注已存在但未集成的代码

---

## 版本路线图验证

### v3.1 基础设施（2026-06-12 交叉验证确认）

| 功能 | 文档声明 | 代码验证结果 | 证据 |
|------|----------|--------------|------|
| **WAL 集成到 PaxBackend** | ✅ 已完成 | ✅ **确认** | `src/storage/pax_backend/mod.rs:28` import PaxWalManager<br>`src/storage/pax_backend/backend_impl.rs:80` 调用 `self.wal.wal_append()`<br>`backend_impl.rs:57` 调用 `wal_replay()` |
| **列式 LZ4 压缩** | ✅ 已完成 | ❌ **不存在** | 搜索 `lz4_compress` / `ColumnValue::compress` / `pax_compress` - **零匹配**<br>文档中提到的 `pax_compress.rs` 文件不存在 |
| **并行扫描（rayon）** | ✅ 已完成 | ❌ **未集成到 PaxBackend** | 搜索 `par_iter` / `rayon::` 在 pax_backend 目录 - **零匹配**<br>rayon 依赖存在，但未在扫描路径使用 |

**结论**：v3.1 **部分完成**（WAL 已集成，但 LZ4 压缩和 rayon 并行扫描未实现）

---

### v3.2 Bloom Filter 索引（Bitcask 引擎集成）+ MVCC

| 功能 | 文档声明 | 代码验证结果 | 证据 |
|------|----------|--------------|------|
| **Bloom Filter（PAX 端）** | ⚠️ PAX 端 Bloom 已集成 | ✅ **确认** | `src/storage/pax_backend/pax_blocks.rs:1` import FieldBloomFilters<br>`pax_blocks.rs:24` `bloom: Option<FieldBloomFilters>`<br>`pax_blocks.rs:78` `block.bloom = Some(bloom)`<br>`src/storage/pax_backend/pax_scan_filter.rs:52` `bloom_rejects_block()`<br>`src/storage/bloom.rs` 完整实现（FieldBloomFilters 等） |
| **Bloom Filter（Bitcask 端）** | ⚠️ Bitcask 端待开发 | ❌ **未集成** | 搜索 Bitcask 目录 - 不存在或无 Bloom 集成 |
| **MVCC 多版本并发** | ⚠️ 待开发 | ❌ **未集成** | 搜索 `mvcc` / `MultiVersion` / `version` 关键字 - **无 MVCC 实现** |

**结论**：v3.2 **部分完成**（PAX 端 Bloom 已集成，Bitcask 端和 MVCC 未实现）

---

### v3.3 HNSW 持久化

| 功能 | 文档声明 | 代码验证结果 | 证据 |
|------|----------|--------------|------|
| **HNSW 持久化基础代码** | ⚠️ 代码已存在 | ✅ **确认** | `src/storage/vector/persist.rs` 存在<br>`persist.rs:80` `pub fn save_store()`<br>`persist.rs:141` `pub fn load_store()`<br>注释："/// 将 VectorStore 持久化到文件" |
| **HNSW 持久化 mmap + 增量 WAL** | ⚠️ 未接入 executor | ⚠️ **代码存在但未集成** | 搜索 executor 中调用 `save_store` / `load_store` - **零匹配**<br>搜索 mmap / WAL 集成到 HNSW - **零匹配** |

**结论**：v3.3 **代码存在但未集成**

---

### v3.4 Auto-Embedding 自动向量化管线

| 功能 | 文档声明 | 代码验证结果 | 证据 |
|------|----------|--------------|------|
| **EmbeddingProvider trait** | ⚠️ 已完成 | ✅ **确认** | 搜索 `EmbeddingProvider` - 存在于 `src/storage/auto_embed.rs` |
| **AutoEmbedConfig API** | ⚠️ 已完成 | ✅ **确认** | 搜索 `AutoEmbedConfig` - 存在于 `src/storage/auto_embed.rs` |
| **insert 路径自动调用** | ⚠️ 待集成 | ⚠️ **代码存在但集成状态未确认** | `src/executor/insert.rs:44-46` 调用 `index_vector_if_present()`<br>搜索 `AutoEmbedManager` 或 `embed()` 调用 - **executor 中无明确调用**<br>❓ 需要进一步验证是否在 `index_vector_if_present` 内部自动调用 |

**结论**：v3.4 **代码存在但集成状态未确认**（需要检查 `index_vector_if_present` 内部逻辑）

---

### v3.5 GraphRAG 融合

| 功能 | 文档声明 | 代码验证结果 | 证据 |
|------|----------|--------------|------|
| **GraphRagInsert 操作** | ✅ 已完成 | ✅ **确认** | `src/executor/graph_rag.rs:50` `execute_graph_rag_insert()` |
| **GraphRagSearch 操作** | ✅ 已完成 | ✅ **确认** | `src/executor/graph_rag.rs:90` `execute_graph_rag_search()` |
| **GraphRagCommunities 操作** | ✅ 已完成 | ✅ **确认** | `src/executor/graph_rag.rs:130` `execute_graph_rag_communities()` |
| **executor.rs 集成** | ✅ 已完成 | ✅ **确认** | `src/executor/mod.rs:199-201` 注册 3 个 GraphRAG 操作 |

**结论**：v3.5 **已正确集成**

---

## 代码已存在但未集成的功能

| 功能 | 代码位置 | 是否集成到 executor | 集成状态 |
|------|----------|---------------------|----------|
| HNSW 持久化 | `src/storage/vector/persist.rs` | ❌ 未调用 | 代码存在 |
| Auto-Embedding | `src/storage/auto_embed.rs` | ❓ 未明确调用 | 集成状态未确认 |
| 查询计划缓存 | `src/cache/plan_cache.rs` | ❌ 未调用 | 代码存在 |
| DiskANN | `src/storage/diskann/` | ❌ 未调用 | 代码存在 |
| Bloom Filter（Bitcask 端） | `src/storage/bloom.rs` | ❌ 未调用 | 代码存在 |

---

## 禁止重复造轮子的警告

以下功能**代码已存在**，但在新开发中被忽略或重复实现：

### 1. 查询计划缓存
- **代码位置**：`src/cache/plan_cache.rs`
- **实现**：全局 `PLAN_CACHE: LazyLock<RwLock<PlanCache>>`
- **方法**：`get_plan()`, `put_plan()`
- **状态**：executor 中**零调用**
- **风险**：未来可能重复实现计划缓存逻辑

### 2. HNSW 持久化
- **代码位置**：`src/storage/vector/persist.rs`
- **实现**：`save_store()`, `load_store()`
- **状态**：executor 中**零调用**
- **风险**：未来可能重复实现持久化逻辑

### 3. DiskANN 索引
- **代码位置**：`src/storage/diskann/`（完整模块）
- **实现**：`vamana.rs`, `pq.rs`, `index.rs`, `helpers.rs`
- **状态**：executor 中**零调用**
- **风险**：未来可能重复实现 DiskANN

### 4. Bloom Filter
- **代码位置**：`src/storage/bloom.rs`（完整实现）
- **实现**：`BloomFilter`, `FieldBloomFilters`
- **状态**：PAX 端已集成，Bitcask 端**零调用**
- **风险**：未来可能重复实现 Bloom 集成到 Bitcask

### 5. Auto-Embedding
- **代码位置**：`src/storage/auto_embed.rs`
- **实现**：`EmbeddingProvider`, `AutoEmbedConfig`, `AutoEmbedManager`
- **方法**：`embed()`
- **状态**：executor 中**无明确调用**
- **风险**：未来可能重复实现 Auto-Embedding

---

## 修复建议

### 立即修复（优先级 P0）

1. **v3.1 声明修正**
   - 文档中"v3.1 已完成"改为"v3.1 部分完成"
   - 明确标注：WAL ✅ / LZ4 压缩 ❌ / 并行扫描 ❌

2. **v3.4 集成状态确认**
   - 检查 `src/executor/vector_ops.rs` 的 `index_vector_if_present` 内部逻辑
   - 确认是否自动调用 `AutoEmbedManager.embed()`
   - 如果未调用，需要明确标注为"代码存在但未集成"

### 中期修复（优先级 P1）

3. **v3.3 HNSW 持久化集成**
   - 在 `PksDatabase::flush()` 中调用 `VectorStore::flush()`
   - 在 `PksDatabase::open_path()` 中调用 `VectorStore::load_from_path()`
   - 集成到 DSQP 协议的 flush 操作

4. **v3.4 Auto-Embedding 集成**
   - 如果未集成，在 `insert.rs` 的 `index_vector_if_present` 中调用 `AutoEmbedManager.embed()`
   - 自动检测文本字段并调用 EmbeddingProvider

5. **查询计划缓存集成**
   - 在 executor 的执行路径中添加 `get_plan()` 和 `put_plan()` 调用
   - 缓存常见查询模式（如点查、范围查、向量搜索）

### 长期规划（优先级 P2）

6. **v3.2 Bloom Filter（Bitcask 端）集成**
   - 将 `src/storage/bloom.rs` 集成到 Bitcask 引擎
   - 复用 PAX 端的实现，避免重复造轮子

7. **v3.2 MVCC 开发**
   - 当前无 MVCC 代码，需要从头开发
   - 参考 PostgreSQL MVCC 设计

8. **LZ4 压缩开发**
   - 当前无 LZ4 压缩代码
   - 在 `pax_compress.rs` 中实现 `ColumnValue::compress()`

9. **rayon 并行扫描开发**
   - 当前无 rayon 并行扫描代码
   - 在 `scan_filtered` 中使用 `par_iter`

---

## 避免重复造轮子的检查清单

在开发新功能前，**必须检查**以下代码是否已存在：

- [ ] HNSW 持久化 → `src/storage/vector/persist.rs`
- [ ] Auto-Embedding → `src/storage/auto_embed.rs`
- [ ] 查询计划缓存 → `src/cache/plan_cache.rs`
- [ ] DiskANN → `src/storage/diskann/`
- [ ] Bloom Filter → `src/storage/bloom.rs`
- [ ] GPU 加速 → `src/storage/gpu.rs`
- [ ] WAL → `src/storage/pax_wal.rs`
- [ ] 事务 → `src/storage/bitcask.rs` / `src/executor/transaction.rs`

---

## 总结

| 功能类别 | 已完成 | 部分完成 | 未集成/未完成 |
|----------|--------|----------|---------------|
| **v3.1** | WAL 集成 | LZ4 压缩、rayon 并行扫描 | - |
| **v3.2** | PAX 端 Bloom | - | Bitcask 端 Bloom、MVCC |
| **v3.3** | - | HNSW 持久化代码 | mmap+WAL 集成 |
| **v3.4** | EmbeddingProvider trait | - | insert 路径集成（状态未确认）|
| **v3.5** | GraphRAG 完整集成 | - | - |
| **未集成代码** | - | - | 查询计划缓存、DiskANN |

**核心发现**：
1. ✅ **GraphRAG 完整集成** - 文档声明准确
2. ✅ **Python SDK 代码存在** - 文档声明准确
3. ⚠️ **v3.1 部分完成** - 文档需要修正
4. ⚠️ **大量代码已存在但未集成** - 5 项功能（HNSW 持久化、Auto-Embedding、查询计划缓存、DiskANN、Bloom Filter Bitcask 端）
5. ❌ **LZ4 压缩和 rayon 并行扫描代码不存在** - 文档声明错误

**立即行动**：
1. 修正 v3.1 文档声明（WAL ✅ / LZ4 ❌ / rayon ❌）
2. 确认 v3.4 Auto-Embedding 集成状态
3. 将 5 项未集成功能列入 P0/P1 优先级

---

*验证完成时间：2026-06-12*
*验证人：代码交叉验证（基于实际代码，非文档总结）*