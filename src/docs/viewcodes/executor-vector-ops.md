# AUDIT-REPORT: src/executor/vector_ops/

## 范围与基线

| 项目 | 内容 |
|---|---|
| 模块 | `src/executor/vector_ops/` |
| 文件 | `mod.rs`(19L) + `search_ops.rs`(237L) + `search_ops_helpers.rs`(216L) + `index_ops.rs`(167L) + `text_hybrid_ops.rs`(199L) |
| 总行数 | 838 |
| 审计方法 | 100% 源码精读 + AUDIT-SOP 12 类 + grep 全调用点核验 |
| 调用点核验 | `index_vector_if_present`(insert.rs:132, utils.rs:144) / `execute_vector_compact`(dispatch.rs:363) / `execute_vector_stats`(dispatch.rs:370) / `execute_vector_search`(dispatch.rs:279, vector_search.rs) / `execute_text_search`(dispatch.rs:280, agent_memory.rs:160) / `execute_hybrid_search`(dispatch.rs:281) / `build_search_results_public`(vector_search.rs:54) — 全部存活，非死代码 |

## 调用点核验明细

```text
index_vector_if_present
├── src/executor/insert.rs:132      (INSERT 路径自动索引)
└── src/executor/utils.rs:144      (utils 批量写入路径)

execute_vector_compact
└── src/executor/dispatch.rs:363   (DsqpOperation::VectorCompact)

execute_vector_stats
└── src/executor/dispatch.rs:370   (DsqpOperation::VectorStats)

execute_vector_search
├── src/executor/dispatch.rs:279   (DsqpOperation::VectorSearch)
└── src/executor/vector_search.rs  (VectorRangeSearch 复用 search 语义)

execute_text_search
├── src/executor/dispatch.rs:280   (DsqpOperation::TextSearch)
└── src/executor/agent_memory.rs:160 (Agent Memory 检索路径)

execute_hybrid_search
└── src/executor/dispatch.rs:281   (DsqpOperation::HybridSearch)

build_search_results_public
└── src/executor/vector_search.rs:54 (VectorRangeSearch 结果构建)
```

## 审计发现

### 🟡-1 recall 公式对无过滤搜索退化为常数 1.0

- **文件**: `search_ops.rs:183`
- **代码**: `let recall = (results.len() as f32 / k as f32).min(1.0);`
- **问题**: HNSW 无过滤搜索返回恰好 `k` 个结果，因此 `results.len() == k`，`recall` 恒等于 `1.0`。RL 反馈回路对绝大多数正常搜索得到恒定最大值，无法区分 `ef` 设置优劣。
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（公式数学正确但物理语义失真）
- **影响**: TranSQL+ RL 自动调参失去学习信号，`ef_multiplier` 可能收敛到随机或次优值
- **建议**: 改用基于距离分布的 recall@k 估计（如 knn-aucc 风格），或至少用 `results.len().min(k) as f32 / store.len() as f32` 做覆盖率估计

### 🟡-2 `req.via["metric"]` 读取后未用于路由

- **文件**: `search_ops.rs:139-143` + `search_ops_helpers.rs:204`
- **代码**:
  ```rust
  // search_ops.rs:139-143
  if let Some(m) = req.via.get("metric").map(|s| s.as_str()) {
      if m == "inner_product" || m == "ip" {
          tracing::info!("MIPS path available via store.search_mips()");
      }
  }
  ```
  随后 `execute_search_dispatch` 使用 `store.config().metric`（存储时的度量），完全忽略请求参数。
- **问题**: 用户请求中指定 `metric: "inner_product"` 或 `metric: "ip"` 时，日志声称 "MIPS path available" 但实际仍按存储时的度量路由。Built-but-not-wired + 注释误导。
- **AUDIT-SOP 归类**: Built-but-not-wired / Comment deception
- **影响**: 客户端无法控制距离度量；若数据以 Euclidean 存储，用户无法强制 MIPS 搜索
- **建议**: 将请求 metric 传入 `execute_search_dispatch` 并覆盖 `store.config().metric`，或明确文档说明 `metric` 参数仅用于 hint

### 🟡-3 `execute_vector_search` 持有 TransQL 写锁贯穿全搜索周期

- **文件**: `search_ops.rs:89-92`
- **代码**: `let mut transql = self.transql_engine().write()...`
- **问题**: TransQL 引擎写锁从 `classify_query` 开始，经 `intent_to_params`、`rerank`、`feedback_params`，贯穿整个搜索。并发搜索必须串行化在 TransQL 引擎上。
- **AUDIT-SOP 归类**: Resource/Cache lifecycle（锁粒度过粗）
- **影响**: 高 QPS 向量搜索场景下，TransQL 引擎成为隐式瓶颈；即使不同表的搜索互相独立，也共用同一把锁
- **建议**: 将 TransQL 交互拆分为 `classify_query`(读) + `feedback_params`(写)，搜索阶段不持有写锁；或改用 `RwLock` 分离读/写

### 🟡-4 `select_search_algorithm` WorkloadProfile 使用硬编码占位值

- **文件**: `search_ops_helpers.rs:134-135`
- **代码**:
  ```rust
  let profile = crate::storage::vector::self_learning::workload::WorkloadProfile {
      ...
      qps: 0.0, // 工作负载 QPS 由 SelfLearning 统计，此处简化
      read_ratio: 0.8,
  };
  ```
- **问题**: `qps: 0.0` 和 `read_ratio: 0.8` 是硬编码占位值。WorkloadTuner 推荐算法时基于虚假数据，推荐结果可能不反映真实工作负载特征。
- **AUDIT-SOP 归类**: Comment deception（注释承认"简化"但未说明影响范围）
- **影响**: SelfLearning 自适应推荐退化为静态路由；`WorkloadTuner` 的价值被大幅削弱
- **建议**: 接入真实 QPS 计数器或暂时移除 WorkloadTuner 路由，直接用距离度量 + 过滤条件判断

### 🟡-5 `feedback_cache` 返回值被静默丢弃

- **文件**: `search_ops.rs:201`
- **代码**: `let _ = store.feedback_cache(recall > 0.8);`
- **问题**: `feedback_cache` 返回调整后的新阈值 `f32`（`search_extra.rs:257-265`）。`let _ =` 丢弃该值，调用方无法记录或返回新阈值。
- **AUDIT-SOP 归类**: Resource/Cache lifecycle（返回值生命周期管理不完整）
- **影响**: 调试时无法观察 vCache 阈值漂移；响应中无法告知客户端当前自适应阈值
- **建议**: 将新阈值记入 tracing 字段或 DsqpResponse metadata，方便监控

### 🟡-6 `resolve_query_vector` lifetime 参数冗余

- **文件**: `text_hybrid_ops.rs:143-146`
- **代码**:
  ```rust
  fn resolve_query_vector<'a>(
      &self,
      req: &'a DsqpRequest,
      query_text: &str,
  ) -> PksResult<(Option<Vec<f32>>, &'a str)>
  ```
- **问题**: 返回的 `&'a str` 实际是字符串字面量 `"hybrid"` / `"hybrid_auto_embed"` / `"text_only_fallback"`（`'static` 生命周期）。`'a` lifetime 参数形同虚设，可能误导读者认为返回引用指向 `req` 内部数据。
- **AUDIT-SOP 归类**: Comment deception / API surface pollution（ lifetime 暗示错误的数据来源）
- **建议**: 改为返回 `String` 或 `&'static str`，移除 lifetime 参数

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|---|---|---|
| 1. Use-after-free | ✅ 无 | 无 unsafe / 裸指针；Arc clone 生命周期正确 |
| 2. Logic-right, Physics-wrong | 🟡 🟡-1 | recall 公式退化为常数 |
| 3. Built-but-not-wired | 🟡 🟡-2 | metric 参数读取后未路由 |
| 4. Fail-open | ✅ 无 | 索引缺失返回空结果而非崩溃 |
| 5. Hash collision | ✅ 无 | match_binary_meta 使用二进制 KV 精确匹配 |
| 6. Fire-and-forget | ✅ 无 | feedback_cache 为同步调用 |
| 7. TOCTOU | ✅ 无 | Arc clone + store lock 模式正确 |
| 8. Resume/Checkpoint | N/A | 无状态搜索操作 |
| 9. Comment deception | 🟡 🟡-4 | WorkloadProfile 注释轻描淡写 |
| 10. Injection surface | ✅ 无 | algorithm 字符串仅用于 match 分支，无代码执行 |
| 11. Dead code with bugs | ✅ 无 | build_search_results_public 被 vector_search.rs 使用 |
| 12. Resource/Cache lifecycle | 🟡 🟡-3/🟡-5 | TransQL 写锁粒度过粗；feedback_cache 返回值丢弃 |

## 结论

`src/executor/vector_ops/` 整体代码质量较高，无内存安全和panic风险。主要问题集中在 **RL 反馈信号失真**（🟡-1）和 **请求参数未接线**（🟡-2）。TransQL 锁粒度（🟡-3）和 WorkloadTuner 占位值（🟡-4）属于架构级债务，不影响正确性但削弱可扩展性和自适应性。

**建议修复优先级**: 🟡-2 > 🟡-1 > 🟡-3 > 🟡-4 > 🟡-5 > 🟡-6
