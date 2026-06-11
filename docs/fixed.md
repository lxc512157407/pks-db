让我继续深挖之前未检查的模块。
        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\vector\mod.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\bm25\mod.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\observer.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\auto_embed.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\agent_memory.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\graph_rag\mod.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\graph_rag\engine.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\vector\store.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\vector\hnsw.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\text_dedup.rs
          

        
            
toolName: search_by_regex
            
status: success
          
query: unwrap\(\)|expect\(|panic!
          

        
            
toolName: search_by_regex
            
status: success
          
query: dead_code
          

        
            
toolName: search_by_regex
            
status: success
          
query: forget|Forget
          

        
            
toolName: search_by_regex
            
status: success
          
query: unregister_observer
          

        
            
toolName: search_by_regex
            
status: success
          
query: register_filtered_observer
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\protocol\operation.rs
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\kg_reasoner\mod.rs
          

        
            
toolName: search_by_regex
            
status: success
          
query: pub fn insert\(|pub fn remove\(|pub fn search\(|pub fn len\(
          

        
            
toolName: search_by_regex
            
status: success
          
query: fn open_path|fn open_memory
          

        
            
toolName: view_files
            
status: success
          
            
filePath: d:\UGit\nnd-all\pks-db\src\storage\pks_backend\mod.rs
          
基于全面深度分析，以下是交叉验证后确认的**真实问题清单**：

---

## 深度挖掘结果（经交叉验证确认）

### 一、协议层完整性问题

#### 问题 1：`Forget` 操作缺失

[agent_memory.rs](file:///d:/UGit/nnd-all/pks-db/src/storage/agent_memory.rs) 文档注释中声明支持 `Forget` 操作：
```json
// 文档第 20 行
{"operation": "forget", "table": "agent_mem", "filters": {"id": 42}}
```

但 [operation.rs](file:///d:/UGit/nnd-all/pks-db/src/protocol/operation.rs) 中**没有定义 `Forget` 枚举变体**，执行器也未实现。这是文档与代码不一致。

#### 问题 2：`Actuate` / `Call` 未路由

协议定义了 [Actuate](file:///d:/UGit/nnd-all/pks-db/src/protocol/operation.rs#L17) 和 [Call](file:///d:/UGit/nnd-all/pks-db/src/protocol/operation.rs#L23)，但 [mod.rs#L216-L223](file:///d:/UGit/nnd-all/pks-db/src/executor/mod.rs#L216-L223) 中这两个操作落入默认分支返回 "尚未实现"。

---

### 二、存储层实现问题

#### 问题 3：Observer 系统 — `unregister_observer` 是空操作

[observer.rs#L59](file:///d:/UGit/nnd-all/pks-db/src/storage/observer.rs#L59)：
```rust
pub fn unregister_observer(observer_id: u64) { let _ = observer_id; }
```
注册了观察者后无法取消注册，会导致内存泄漏。

#### 问题 4：Observer 系统 — `filters` 字段从未使用

[observer.rs#L30-L31](file:///d:/UGit/nnd-all/pks-db/src/storage/observer.rs#L30-L31)：
```rust
struct ObserverEntry {
    table: String,
    #[allow(dead_code)]
    filters: Option<HashMap<String, serde_json::Value>>,  // 从未被检查
    callback: ObserverCallback,
}
```

[observer.rs#L67-L72](file:///d:/UGit/nnd-all/pks-db/src/storage/observer.rs#L67-L72) 中 `dispatch_event` 仅按 table 匹配，不检查 filters：
```rust
for entry in &*observers {
    if entry.table == event.table {  // 仅按表名匹配，忽略了 filters
        (entry.callback)(&event);
    }
}
```

`register_filtered_observer` 函数存在但从未被调用。

#### 问题 5：HNSW 图结构持久化未实现

[hnsw_persist.rs#L37-L69](file:///d:/UGit/nnd-all/pks-db/src/storage/hnsw_persist.rs#L37-L69)：
- `save_hnsw()` 写入 header 后不写节点数据（空操作）
- `load_hnsw()` 返回 `Unsupported` 错误
- 备用方案 `save_vectors()` / `load_vectors()` 工作正常，但加载时需重建图

#### 问题 6：`StorageBackend::open()` 返回 `unimplemented!`

[mod.rs#L150-L152](file:///d:/UGit/nnd-all/pks-db/src/storage/pks_backend/mod.rs#L150-L152)：
```rust
fn open(&self, _path: &std::path::Path) -> crate::error::PksResult<()> {
    unimplemented!("使用 PksBackend::open_path() 或 open_memory()")
}
```

#### 问题 7：`find_range_sorted()` 返回空向量

[mod.rs#L135-L137](file:///d:/UGit/nnd-all/pks-db/src/storage/pks_backend/mod.rs#L135-L137)：
```rust
fn find_range_sorted(&self, _field: &str, _low: f64, _high: f64) -> Vec<u64> {
    Vec::new()
}
```

---

### 三、执行器层质量问题

#### 问题 8：Auto-Embed 配置/状态硬编码

[auto_embed.rs#L17-L54](file:///d:/UGit/nnd-all/pks-db/src/executor/auto_embed.rs#L17-L54)：
- `execute_auto_embed_config()` — 返回 "configured" 但未实际配置
- `execute_auto_embed_status()` — 返回硬编码 `provider: "dummy"`, `dimension: 128`
- `execute_auto_embed()` — 硬编码使用 `DummyProvider::new(128)`

存储层有完整的 `AutoEmbedManager` 和 `EmbedConfig`，但执行器未使用。

#### 问题 9：GraphRAG Communities 是占位实现

[graph_rag.rs#L114-L126](file:///d:/UGit/nnd-all/pks-db/src/executor/graph_rag.rs#L114-L126)：
```rust
pub fn execute_graph_rag_communities(&self, _req: &DsqpRequest) -> PksResult<DsqpResponse> {
    Ok(DsqpResponse {
        data: vec![HashMap::from([
            ("status".into(), json!("ok")),
            ("message".into(), json!("使用 graph_rag_insert 插入文档后自动检测社区")),
        ])],
        ...
    })
}
```
存储层 `GraphRagEngine::get_communities()` 和 `detect_communities()` 已实现，但执行器未调用。

#### 问题 10：GraphRAG Search 未使用完整引擎

[graph_rag.rs#L58-L111](file:///d:/UGit/nnd-all/pks-db/src/executor/graph_rag.rs#L58-L111)：
- 当前：实体抽取 → KG 模式匹配查询
- 存储层 `GraphRagEngine::search()` 完整流程：实体抽取 → 语义涟漪 → 向量搜索 → RRF 融合 → 图感知重排序
- 执行器未使用 `GraphRagEngine`，只用了 `EntityExtractor` + `KG_GRAPHS`

#### 问题 11：`execute_observe` 的回调是空函数

[agent_memory.rs#L21-L24](file:///d:/UGit/nnd-all/pks-db/src/executor/agent_memory.rs#L21-L24)：
```rust
pub fn execute_observe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
    let table = req.table.clone();
    let ts = obs::current_timestamp();
    register_observer(&table, move |_event| {});  // 空回调
    ...
}
```
注册了空回调，Push 模式实际上不做任何事情。

---

### 四、数据完整性问题

#### 问题 12：向量索引与存储后端不同步

向量索引存储在全局静态变量 [VECTOR_STORES](file:///d:/UGit/nnd-all/pks-db/src/executor/mod.rs#L59-L60)（内存中），与存储后端 `storage` 分离：

- 插入时通过 `index_vector_if_present()` 写入内存向量索引
- 删除时 [delete.rs](file:///d:/UGit/nnd-all/pks-db/src/executor/delete.rs) 只删除存储后端数据，**不删除向量索引中的对应向量**
- 重启后向量索引丢失，需要重建

#### 问题 13：文本索引（BM25）与存储后端不同步

文本索引存储在全局静态变量 [TEXT_INDEXES](file:///d:/UGit/nnd-all/pks-db/src/executor/mod.rs#L62-L63)（内存中）：

- 插入时通过 `index_text_if_present()` 写入内存文本索引
- 删除/更新时**不更新文本索引**
- 重启后文本索引丢失

---

### 五、`#[allow(dead_code)]` 汇总

代码中存在 **35 处** `#[allow(dead_code)]`，其中关键的：

| 位置 | 说明 |
|------|------|
| [mod.rs#L65-L67](file:///d:/UGit/nnd-all/pks-db/src/executor/mod.rs#L65-L67) | `DEDUP_INDEXES` 全局变量 |
| [mod.rs#L72-L74](file:///d:/UGit/nnd-all/pks-db/src/executor/mod.rs#L72-L74) | `ALT_INDEXES` 全局变量 |
| [mod.rs#L76-L78](file:///d:/UGit/nnd-all/pks-db/src/executor/mod.rs#L76-L78) | `CAMAL_TUNERS` 全局变量 |
| [observer.rs#L58-59](file:///d:/UGit/nnd-all/pks-db/src/storage/observer.rs#L58-L59) | `unregister_observer` 空函数 |
| [observer.rs#L46-56](file:///d:/UGit/nnd-all/pks-db/src/storage/observer.rs#L46-L56) | `register_filtered_observer` 未使用 |

---

### 六、总结

| 类别 | 问题数 | 严重度 |
|------|--------|--------|
| **数据一致性** | 2 | 🔴 高 |
| **协议完整性** | 2 | 🟡 中 |
| **存储层缺陷** | 5 | 🟡 中 |
| **执行器质量问题** | 4 | 🟡 中 |

**最关键的 2 个问题**：

1. **向量/文本索引删除不同步** — 删除或更新数据时，内存中的 HNSW 和 BM25 索引不更新，导致搜索结果包含已删除数据
2. **GraphRAG Search 未使用完整引擎** — 存储层已实现完整的语义涟漪 + RRF 融合 + 图感知重排序流程，但执行器只用了简化版