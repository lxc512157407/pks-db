# DataFusion 集成计划

**目标**：实现 PKS-DB 100% SQL 支持，通过 DataFusion 集成 + 智能缓存架构

**时间线**：3-4 周（PAX列存架构简化Arrow转换，节省1-2周）

**架构原则**：
- 两层参数化（翻译时 + 查询时）
- 智能路由（简单 DSQP，复杂 DataFusion）
- 执行计划缓存（TTL + 失效管理）
- 最小化性能损耗
- **PAX列存优势**：Vec<ColumnValue> → Arrow Array 直接映射，无需行列旋转

---

## Phase 1: DataFusion 基础集成 (1-2 周)

### 1.1 依赖和基础设施

**目标**：添加 DataFusion 依赖和基础配置

**技术任务**：
- [ ] 添加 `datafusion` 和 `arrow` 依赖到 Cargo.toml
- [ ] 配置 feature gate：`datafusion-integration`（默认关闭）
- [ ] 版本锁定：datafusion 40+, arrow 52+
- [ ] 编译测试：确保基础编译通过

**预计时间**：1 天

**风险**：
- 依赖包体积增加（~200MB）
- 编译时间增加（~3-5 分钟）
- 二进制大小增加（~50MB）

### 1.2 TableProvider 实现

**目标**：实现 PKS 存储到 DataFusion 的适配层

**PAX列存优势**：PKS-DB使用PAX列存架构，`Vec<ColumnValue>` → Arrow Array 直接映射：
```rust
// src/storage/columnar_store/types.rs
pub enum ColumnValue {
    Int64(i64),    // 直接映射 → Arrow Int64Array
    Float64(f64),  // 直接映射 → Arrow Float64Array
    String(String), // 直接映射 → Arrow StringArray
    Bool(bool),    // 直接映射 → Arrow BooleanArray
    Null,         // 直接映射 → Arrow null bitmap
}

// 转换示例：零拷贝或微拷贝转换
fn column_to_arrow(values: Vec<ColumnValue>) -> Arc<Array> {
    match values[0] {
        ColumnValue::Int64(_) => Int64Array::from(values),
        ColumnValue::Float64(_) => Float64Array::from(values),
        // ... 直接映射，无需行列旋转
    }
}
```

**技术任务**：
```rust
// src/datafusion/pks_provider.rs
pub struct PksTableProvider {
    storage: Arc<dyn StorageBackend>,
    table_name: String,
    entity_def: Arc<EntityDef>,
}

impl TableProvider for PksTableProvider {
    fn schema(&self) -> Schema {
        // ✅ 简化：ColumnValue → Arrow DataType 直接映射
        // 无需复杂类型推断
    }
    
    fn scan(&self, projection: Option<Vec<String>>) -> Vec<RecordBatch> {
        // ✅ 简化：PaxBlock.columns → Arrow Arrays 直接转换
        // Vec<ColumnValue> → Arrow Array，行列旋转已由PAX架构处理
    }
    
    fn statistics(&self) -> Statistics {
        // 统计信息收集（CBO 优化器需要）
    }
}
```

**预计时间**：1-2 天（PAX简化后减少1天）

**技术难点**：
- ✅ **已简化**：ColumnValue 到 Arrow Array 的类型映射直接对应
- ✅ **已简化**：无需行列转换，PAX架构已按列存储
- 动态 schema 推断（仍需处理）

### 1.3 SessionContext 集成

**目标**：创建 PKS 的 DataFusion 上下文管理

**技术任务**：
```rust
// src/datafusion/context.rs
pub struct PksSessionContext {
    storage: Arc<dyn StorageBackend>,
    entity_graph: Arc<DashMap<String, EntityDef>>,
    table_providers: HashMap<String, Arc<PksTableProvider>>,
    cache_manager: Arc<CacheManager>,
}

impl PksSessionContext {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        // 初始化 DataFusion SessionContext
        // 注册 PKS TableProvider
    }
    
    pub fn register_table(&mut self, table: &str) -> Result<()> {
        // 动态注册表到 DataFusion
    }
}
```

**预计时间**：1-2 天

### 1.4 基础 SQL 执行测试

**目标**：验证 DataFusion 基础功能

**技术任务**：
- [ ] 简单 SELECT 查询测试
- [ ] WHERE 条件测试
- [ ] 基础性能测试（vs DSQP 直查）

**预计时间**：1 天

**Phase 1 总计**：4-6 天（PAX简化后减少1-2天）

---

## Phase 2: 智能路由和两层缓存 (2 周)

### 2.1 翻译时参数化（结构缓存）

**目标**：实现 SQL 结构的参数化提取和缓存

**技术任务**：
```rust
// src/datafusion/param_extractor.rs
pub struct SqlPatternExtractor {
    // SQL 模式提取：忽略具体值
    fn extract_pattern(&self, sql: &str) -> SqlPattern {
        // "WHERE age > 18" → "WHERE age > $1"
        // "WHERE age > 20" → "WHERE age > $1"（相同模式）
    }
    
    fn generate_pattern_key(&self, pattern: &SqlPattern) -> String {
        // 生成缓存 key
        // "users.SELECT.age_gt_param"
    }
}

// 翻译缓存
struct TranslationCache {
    key: String,                    // "users.SELECT.age_gt_param"
    dsqp_template: DsqpRequest,   // 参数化模板
    created_at: u64,
}
```

**预计时间**：2-3 天

**技术难点**：
- SQL 参数化算法设计
- 等价 SQL 模式识别（age > 18 vs age > 20）

### 2.2 查询时参数化（结果缓存）

**目标**：实现精确查询结果的 ID 映射缓存

**技术任务**：
```rust
// src/datafusion/execution_cache.rs
pub struct ExecutionCache {
    cache_key: String,            // "users.age>18"（包含值）
    id_list: Vec<i64>,             // 结果 ID 列表
    created_at: u64,
    ttl: u64,                     // TTL 时间
    access_count: u64,            // 访问计数（用于统计）
}

pub struct CacheManager {
    translation_cache: RwLock<HashMap<String, TranslationCache>>,
    execution_cache: RwLock<HashMap<String, ExecutionCache>>,
    
    fn get_or_execute(&self, sql: &str) -> Vec<i64> {
        // 查询执行缓存
        let cache_key = generate_exact_key(sql);
        
        match self.get_execution_cache(&cache_key) {
            Some(cached) if !self.is_expired(&cached) => {
                cached.id_list.clone()
            }
            _ => {
                // DataFusion 执行
                let id_list = self.execute_datafusion(sql)?;
                self.cache_execution(cache_key, id_list.clone());
                id_list
            }
        }
    }
}
```

**预计时间**：3-4 天

**技术难点**：
- TTL 计算策略（根据查询复杂度）
- 缓存 key 生成（确保唯一性）
- 内存管理（LRU 淘汰策略）

### 2.3 智能路由器

**目标**：实现 DSQP vs DataFusion 的智能路由

**技术任务**：
```rust
// src/datafusion/router.rs
pub struct SqlRouter {
    executor: Arc<DsqpExecutor>,
    datafusion_ctx: Arc<PksSessionContext>,
    cache_manager: Arc<CacheManager>,
}

impl SqlRouter {
    pub fn route_query(&self, sql: &str) -> RoutingDecision {
        // 1. 尝试从执行缓存获取 ID 列表
        if let Some(id_list) = self.check_execution_cache(sql) {
            return RoutingDecision::DsqpByIds(id_list);
        }
        
        // 2. 判断查询复杂度
        let complexity = self.analyze_complexity(sql);
        
        match complexity {
            Complexity::Simple => {
                // 简单查询 → 尝试转 DSQP
                match self.try_translate_to_dsqp(sql) {
                    Ok(dsqp_request) => RoutingDecision::Dsqp(dsqp_request),
                    Err(_) => RoutingDecision::DataFusion,
                }
            }
            Complexity::Complex => {
                // 复杂查询 → 直接到 DataFusion
                RoutingDecision::DataFusion
            }
        }
    }
}

pub enum RoutingDecision {
    Dsqp(DsqpRequest),              // 直接到 DSQP
    DsqpByIds(Vec<i64>),          // DSQP 按 ID 查询
    DataFusion,                    // DataFusion 执行
    Hybrid,                        // 混合模式
}

#[derive(PartialEq)]
pub enum Complexity {
    Simple,      // 简单 CRUD
    Medium,      // 中等复杂度（简单 JOIN）
    Complex,     // 复杂查询（多表 JOIN / 子查询）
}
```

**预计时间**：2-3 天

**技术难点**：
- 查询复杂度评估算法
- DSQP 转译可行性判断
- 性能预估模型

**Phase 2 总计**：7-10 天

---

## Phase 3: 失效管理和 TTL (1 周)

### 3.1 DELETE 事件失效

**目标**：实现精确的 DELETE 事件缓存失效

**技术任务**：
```rust
// src/datafusion/invalidation.rs
pub struct InvalidationManager {
    execution_cache: Arc<RwLock<HashMap<String, ExecutionCache>>>,
}

impl InvalidationManager {
    pub fn on_delete(&self, table: &str, deleted_id: i64) {
        // 查找所有涉及此 ID 的缓存并失效
        let keys_to_invalidate = self.find_related_caches(table, deleted_id);
        
        for key in keys_to_invalidate {
            self.execution_cache.write().remove(&key);
        }
    }
    
    fn find_related_caches(&self, table: &str, id: i64) -> Vec<String> {
        // 查找包含此 ID 的缓存 key
        // "users.age>18" 如果 id=15 在列表中，需要失效
    }
}
```

**预计时间**：2-3 天

**技术难点**：
- 高效的相关缓存查找算法
- 避免过度失效（保持缓存命中率）

### 3.2 TTL 机制实现

**目标**：实现智能 TTL 管理

**技术任务**：
```rust
// src/datafusion/ttl.rs
pub struct TtlManager {
    default_ttl: Duration,
    per_query_ttl: RwLock<HashMap<String, Duration>>,
}

impl TtlManager {
    pub fn calculate_ttl(&self, sql: &ParsedSql) -> Duration {
        let base_ttl = self.default_ttl;
        
        // 根据查询复杂度调整
        let complexity_factor = match sql.complexity {
            Complexity::Simple => 1.0,
            Complexity::Medium => 0.5,     // 中等查询，TTL 更短
            Complexity::Complex => 0.2,    // 复杂查询，TTL 更短
        };
        
        // 根据数据变化频率调整
        let mutation_rate = self.get_mutation_rate(&sql.tables);
        let mutation_factor = if mutation_rate > 10.0 {
            0.1  // 高频变化，TTL 更短
        } else {
            1.0  // 正常情况
        };
        
        base_ttl * complexity_factor * mutation_factor
    }
    
    pub fn is_expired(&self, cache: &ExecutionCache) -> bool {
        let now = SystemTime::now();
        let elapsed = now.duration_since(cache.created_at);
        
        elapsed > cache.ttl
    }
}
```

**预计时间**：2 天

### 3.3 关联表变化失效

**目标**：处理 JOIN 查询的关联表变化

**技术任务**：
```rust
impl InvalidationManager {
    pub fn on_table_change(&self, table: &str, change_type: TableChange) {
        match change_type {
            TableChange::Insert => {
                // 新增数据 → 不立即失效，依赖 TTL
            }
            TableChange::Update => {
                // 更新数据 → 不影响缓存
            }
            TableChange::Delete => {
                // 删除数据 → 立即失效相关缓存
                self.invalidate_related_caches(table);
            }
            TableChange::SchemaChange => {
                // 表结构变化 → 失效所有涉及此表的缓存
                self.invalidate_table_caches(table);
            }
        }
    }
    
    pub fn on_join_data_change(&self, primary_table: &str, related_tables: Vec<&str>) {
        // JOIN 查询中，任一表变化都需要考虑
        // 策略：失效所有涉及此表的 JOIN 查询缓存
    }
}
```

**预计时间**：2-3 天

**Phase 3 总计**：6-8 天

---

## Phase 4: 性能优化和测试 (1 周)

### 4.1 格式转换优化

**目标**：优化 PAX ColumnValue → Arrow Array 的性能

**PAX简化优势**：由于PAX架构已按列存储，转换逻辑极简：
```rust
// 示例：Vec<ColumnValue> → Arrow Int64Array
let ints: Vec<i64> = values.iter()
    .filter_map(|v| match v {
        ColumnValue::Int64(n) => Some(*n),
        _ => None
    })
    .collect();
let array = Int64Array::from(ints);
```

**技术任务**：
- [ ] 实现批量转换（减少函数调用开销）
- [ ] 内存池管理（减少分配开销）
- [ ] Null bitmap 优化（直接映射ColumnValue::Null）

**预计时间**：1-2 天（PAX简化后减少1天）

### 4.2 集成测试

**目标**：完整的集成测试覆盖

**技术任务**：
```rust
// tests/datafusion_integration_test.rs
mod datafusion_integration_tests {
    #[tokio::test]
    async fn test_simple_select_via_datafusion() {
        // 验证简单 SELECT 通过 DataFusion 执行
    }
    
    #[tokio::test]
    async fn test_execution_cache_hit() {
        // 验证执行缓存命中
    }
    
    #[tokio::test]
    async fn test_ttl_expiration() {
        // 验证 TTL 过期机制
    }
    
    #[tokio::test]
    async fn test_delete_invalidation() {
        // 验证 DELETE 事件失效
    }
    
    #[tokio::test]
    async fn test_smart_routing() {
        // 验证智能路由正确性
    }
    
    #[tokio::test]
    async fn test_hybrid_query() {
        // 验证混合模式查询
    }
}
```

**预计时间**：2-3 天

### 4.3 性能基准测试

**目标**：建立性能基准，验证架构优势

**测试场景**：
- 简单查询性能对比（DSQP vs DataFusion）
- 缓存命中率统计
- 格式转换开销评估
- 混合查询性能验证

**预计时间**：1-2 天

**Phase 4 总计**：5-8 天

---

## 风险评估

### 🔴 高风险

| 风险 | 影响 | 缓解措施 |
|------|------|---------|
| **性能回退** | DataFusion 格式转换成本 | 批量转换 + SIMD 优化 |
| **内存占用** | 缓存内存消耗 | LRU 淘汰 + 内存限制 |
| **复杂度爆炸** | 智能路由逻辑复杂 | 分阶段实现，充分测试 |

### 🟡 中风险

| 风险 | 影响 | 缓解措施 |
|------|------|---------|
| **缓存一致性** | 缓存数据不一致 | TTL + 事件失效双重保障 |
| **依赖维护** | DataFusion 版本升级 | 版本锁定 + 升级测试 |

---

## 交付物

### 软件交付物

1. **新增模块**：
   - `src/datafusion/` （DataFusion 集成层）
   - `src/sql_compat/router.rs` （智能路由器）
   - `src/sql_compat/cache.rs` （缓存管理器）

2. **配置更新**：
   - `Cargo.toml` （DataFusion 依赖）
   - `Cargo.lock` （版本锁定）

3. **文档交付物**：
   - DataFusion 集成指南
   - 性能测试报告
   - API 使用示例

### 时间线总结

| Phase | 内容 | 时间 |
|-------|------|------|
| **Phase 1** | DataFusion 基础集成 | 5-8 天 |
| **Phase 2** | 智能路由和两层缓存 | 7-10 天 |
| **Phase 3** | 失效管理和 TTL | 6-8 天 |
| **Phase 4** | 性能优化和测试 | 4-6 天 |
| **总计** | 完整集成 | **3-4 周**（PAX简化节省1-2周） |

---

## 成功标准

### 功能完整性
- ✅ 支持 100% 标准 SQL 语法
- ✅ 简单查询性能：DSQP ≥ 原生 DSQP
- ✅ 复杂查询：DataFusion 正确执行
- ✅ 缓存命中率 ≥ 60%

### 性能指标
- 简单查询延迟：≤ 1.5× DSQP 直查
- 复杂查询首次：≤ DataFusion 原生性能
- 复杂查询缓存命中：≤ 0.5× DSQP 直查
- 内存占用：≤ 500MB（缓存）

### 可维护性
- 代码覆盖率 ≥ 70%
- 集成测试通过率 100%
- 文档完整性：API + 使用指南

---

**计划创建日期**：2026-07-10
**计划状态**：待审批
**建议优先级**：P1（按需执行）
