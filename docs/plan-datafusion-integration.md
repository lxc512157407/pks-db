# DataFusion 集成计划

**目标**：实现 PKS-DB 100% SQL 支持，通过 DataFusion 集成 + 智能缓存架构

**时间线**：3-4 周（PAX列存架构简化Arrow转换，节省1-2周）

> ## 实施进度（2026-07-10）
>
> **Phase 1 ✅ 已完成**（feature `datafusion-integration` / `sql-full`）。
>
> 交付物：`src/datafusion/`（`mod.rs` / `arrow_conv.rs` / `pks_provider.rs` / `context.rs` / `router.rs`）+
> `tests/datafusion_integration_test.rs`。7 个集成测试 + 4 个单元测试全绿。
>
> **关键实施决策（与原计划的偏差）**：
> - **建在 `StorageBackend` trait 上，而非 PaxBlock 内部**：`PksDb` 实际持有 `Arc<dyn StorageBackend>`，
>   trait 是所有后端（Bitcask/Pax）统一读路径；一套实现覆盖全部后端，正确性优先。原计划伪代码按
>   `ColumnValue`/`PaxBlock` 直接映射，那只是某个后端的内部细节。
> - **只依赖 `datafusion`，复用其 re-export 的 `arrow`**（`datafusion::arrow::*`），不单独依赖 arrow crate，
>   从根上消除原计划「datafusion 40 / arrow 52」版本错配风险。实际锁定 **datafusion 47 / arrow 55**。
> - **scan 复用 DataFusion 自带 `MemTable`**（`datafusion::datasource::memory`），而非直接构造 `MemoryExec`
>   （datafusion 47 已把 MemoryExec 迁到 datasource crate，且仅在内部暴露）。投影/limit 交 MemTable 处理。
> - **完全插件化、零核心改动**：只读复用 `PksDb::storage()` / `entity_graph()` 公开访问器；未触碰任何
>   存储/执行核心代码。feature 默认关闭，`cargo check`（默认）零回归。
> - **附带修复 `sql_compat` translator 两个 bug**（DSQP 路由依赖）：① filter 格式 `{field:"$op"}`+
>   `field_value` → 正确的 `{field:{"$op":v}}`；② 投影 fields key `"select"` → 表名
>   （执行器按 `fields[<table>]` 取列）。并修正 AND 臂被通用 BinaryOp 臂吞掉的 shadowing。
> - **路由器 `PksSqlRouter`**：转译前先做复杂度检测（JOIN/多表/GROUP BY/HAVING/聚合函数/子查询/UNION），
>   命中即兜底 DataFusion，避免转译器对 JOIN 静默只取左表、对聚合当通配符的语义丢失。
>
> **Phase 2 ✅ 已完成**（执行层缓存，§2.2/§2.3）。
>
> 交付物：`src/datafusion/cache.rs`（`DataFusionCache`：moka TinyLFU + TTL + 容量淘汰 + 命中统计 +
> 按表失效钩子），router 集成执行缓存。新增测试 `router_execution_cache_hits_on_repeat` + 2 个缓存单元测试。
>
> - **执行缓存**：复杂查询（DataFusion 路径）首次执行后按精确 SQL 键缓存结果（`Arc<Vec<RecordBatch>>`，
>   Arc 引用计数克隆零拷贝）；后续相同查询命中直接返回，跳过 DataFusion 重算。TTL 默认 300s、容量 1024，
>   `with_cache_config` 可调。`execute()` 先查缓存（命中即时返回），再 DSQP，再 DataFusion+写缓存。
> - **`RouteResult::DataFusionCacheHit`** 新变体区分命中与首次执行，便于上层观测。
> - **按表失效钩子**：缓存写入时记录涉及表名（`extract_table_names`），`invalidate_table(table)` 供
>   Phase 3 的 DELETE 事件失效调用（精确失效，避免过度淘汰）。
> - **范围取舍**：未实现 §2.1 的「翻译时参数化（pattern 结构缓存）」——DSQP 转译本身极廉价（μs 级）且
>   引擎已有自身 `CacheManager` 覆盖 DSQP 结果，pattern 层边际价值低；优先交付高价值的执行缓存。
>
> **Phase 3 ✅ 已完成**（失效管理，§3.1/§3.3）。
>
> 交付物：router 写/DDL 事件失效 + 公开 API `invalidate_for_sql(sql)`。3 个新测试全绿。
>
> - **架构现实**：缓存挂 router（查询侧），写入在 PksDb（存储侧），二者解耦。因此：
>   - **经 router 的写/DDL**（如 UPDATE）→ `execute()` 执行成功后**自动失效**涉及表缓存（事件失效）。
>   - **外部直写 PksDb**（不经 router）→ 应用**显式调用 `invalidate_for_sql(sql)`**；否则依赖 TTL 自然过期（安全网）。
>   - 零核心改动：失效逻辑全在 router 内，不挂存储/执行核心。
> - **失效粒度**：数据写（INSERT/UPDATE/DELETE）→ 精确按表失效（`invalidate_table`，复用 Phase 2 的表名记录）；
>   DDL/TRUNCATE（CREATE/ALTER/DROP）→ schema 变更 → 清空全部缓存（§3.3）。
> - **写语句表名提取**：`write_invalidation(sql)` 解析 sqlparser AST——`Insert.table: TableObject`、
>   `Update.table`、`Delete.tables/from: FromTable`，正确识别写操作涉及的表。
> - **范围取舍**：未做 §3.2 的「TTL 智能调节（按复杂度/变更频率）」——moka 全局 TTL 已是可靠安全网，
>   变更频率感知需写观察统计、边际价值有限；保持简单。
>
> **已知遗留（非本 Phase 范围）**：`sql_compat` 的 INSERT/DELETE 仍为 stub（`test_parse_insert` 预存失败，
>   故 router 无法直接执行 INSERT/DELETE——但 `invalidate_for_sql` 仍能识别它们供外部失效）；
> filter 真正下推 `scan_filtered`、转换性能优化 + 基准（Phase 4）。
>
> **Phase 4 ✅ 已完成**（性能优化 + 基准，§4.1/§4.3）。
>
> 交付物：`PksTableProvider::statistics()`（CBO）、`register_all` 热路径优化、
> `benches/datafusion_benchmark.rs`（criterion 基准）+ 统计单元测试。
>
> - **`statistics()`（§4.1）**：向 DataFusion 报告精确行数（`storage.count(table)` → `Precision::Exact`），
>   让 CBO 优化器选择更好的计划（broadcast vs hash join）。列级统计留空。
> - **`register_all` 热路径优化**：先查 `table_exist` 再 clone，避免每次 `sql()` 调用对已注册表的冗余 clone。
> - **基准测试（§4.3，`cargo bench --features manual-bench,sql-full --bench datafusion_benchmark`）**：
>
>   | 路径 | 耗时 | 相对缓存命中 |
>   |------|------|------------|
>   | `dsqp_simple_select`（简单→DSQP） | **824 µs** | 67× |
>   | `datafusion_join_first`（复杂 JOIN 首次→DataFusion） | **1.30 ms** | 106× |
>   | `datafusion_join_cache_hit`（复杂 JOIN 命中缓存） | **12.3 µs** | 1×（基线） |
>
>   **结论**：缓存命中比首次 DataFusion 快 **106×**；缓存命中是 DSQP 开销的 **0.015×** ——
>   远超成功标准「复杂查询缓存命中 ≤ 0.5× DSQP 直查」。简单查询 DSQP（824µs）快于 DataFusion 首次（1.30ms），
>   证实双路由决策正确。（基准用 0 命中 WHERE 隔离路径开销，500 行数据集。）
>
> **4 个 Phase 全部完成** 🎉。累计 **15 集成测试 + 6 单元测试全绿**（唯一失败是预存 `test_builder_persisted` Windows 权限问题）。
> 三套 build 配置全绿，默认零回归。datafusion 模块全部文件 ≤400 行（铁律达标）。
>
> ---
>
> ## Phase 4 之后的优化 + 边界测试（2026-07-11）
>
> ### 性能优化（#1/#2/#3 + PaxBackend 核心修复）
>
> | 优化 | 实测 | 说明 |
> |------|------|------|
> | #3 单次解析 | 消除 3~4× 冗余 sqlparser 解析 | router.rs 重构，AST 复用 |
> | #2 投影下推 | `SELECT email`(1列) **1.71ms** vs `SELECT *`(4列) **2.17ms**（5000行）→ 省 21% | scan_projected 只读所需列 |
> | #1 filter 下推 eq | PaxBackend 列存 **402µs** vs 全扫 **1.74ms** → **快 4.3×** | bloom 块级剪枝 |
> | #1 filter 下推 range | PaxBackend **306µs** vs **1.60ms** → **快 5.2×** | zone-map 块级剪枝 |
>
> **filter 下推安全约束**：仅对「该列只出现一次」的 filter 下推（同列多算子——如 BETWEEN 展开为 `$gte`+`$lte`——存储格式无法表达，交 DataFusion 兜底）。
>
> **附带修 PaxBackend 范围过滤核心 bug**：`scan_filtered` 的 `$gte/$gt/$lte` 返回全表（precompute_filter_cols 排除范围、scalar_scan_block 只做等值）→ 修复为 `protocol::parse_filter + eval_filter_op` 逐行过滤。
>
> **附带修 Bitcask 持久化模式核心 bug**（`test_builder_persisted` 转绿，项目首次 100% 全绿）：路径语义冲突——上层把 path 当目录、Bitcask engine 把 base 当文件。修复：path 保持为目录，engine 在目录内开 `pks.data`。
>
> ### SQL 完整 CRUD + 边界测试
>
> **sql_compat 完整化**：补全 INSERT/DELETE 转译（原为 stub）、修 `$eq` 零命中（裸值跨后端兼容）、修 `SELECT *` 零行（纯通配符留空 fields → 全表扫）、修 ORDER BY/LIMIT 静默丢弃、CTE/子查询路由到 DataFusion。
>
> **HTTP `/sql` 接 router**：`handle_sql_post` 启用 `datafusion-integration` 时走 `PksSqlRouter`（双路由+缓存+DataFusion 兜底），`execute_rows` 统一 RouteResult → JSON 行。
>
> **三批 SQL 边界测试（35 测试全绿，挖出 + 修了 7 个静默正确性 bug）**：
>
> | 批次 | 覆盖 | 修的 bug |
> |------|------|---------|
> | 1（8 测试）| CAST/CASE/函数/算术/OR/IN/IS NULL | IN/IS NULL WHERE 静默丢弃 → `_=>Err` 交 DataFusion |
> | 2（14 测试）| DISTINCT/JOIN/BETWEEN/LIKE/NOT IN/聚合/GROUP BY/HAVING/COALESCE/UNION/自连接/子查询/ORDER BY/LIMIT/OFFSET | ① 下推同列多算子丢条件 ② DISTINCT 被忽略 |
> | 3（13 测试）| 窗口函数/递归 CTE/INTERSECT/EXCEPT/EXISTS/FROM 子查询/多聚合/NULL 逻辑/类型/字符串/数学函数 | NULL `=NULL` 静默丢弃（三值逻辑错误）|
>
> SQL 覆盖面：**DML + WHERE(eq/range/IN/IS NULL/BETWEEN/LIKE/NOT IN/OR/AND/嵌套) + ORDER BY(多列) + LIMIT/OFFSET + JOIN(INNER/LEFT/自/3表) + 聚合(GROUP BY/HAVING/多聚合) + DISTINCT + 集合(UNION/INTERSECT/EXCEPT) + 子查询(IN/EXISTS/标量/FROM) + CTE(含递归) + 窗口函数(RANK/ROW_NUMBER) + CAST/CASE/函数(字符串/数学/COALESCE) + NULL 三值逻辑 + 类型转换**。
>
> ### 最终状态
>
> - **58 集成测试 + 6 单元测试，全部全绿**（含修好的 `test_builder_persisted`）
> - 四套 build 配置全绿（default / datafusion-integration / sql-compat / sql-full）
> - datafusion 模块全部文件 ≤400 行（铁律达标）
>
> ---
>
> ## 已知缺口与后续路线（2026-07-11 更新）
>
> ### ✅ 类型系统扩展（已完整实现）
>
> **当前 FieldType 包含 12 种类型**：`I64 / F64 / String / Bool / Bytes / Json / Date / Timestamp / Decimal / Enum / UUID / Serial`。
>
> | 类型 | 状态 | 实现位置 | 说明 |
> |------|------|---------|------|
> | **Date/Timestamp** | ✅ 已实现 | `FieldType::Date/Timestamp` + `ExtendedValue::Date/Timestamp/TimestampMs` | 支持 Arrow Date32/Timestamp 转换，含工厂函数 `date()/timestamp_now()` |
> | **Decimal/Numeric** | ✅ 已实现 | `FieldType::Decimal { precision, scale }` + `ExtendedValue::Decimal { precision, scale, value }` | 精度验证（1-38）、值验证、字符串存储保证精度 |
> | **Enum** | ✅ 已实现 | `FieldType::Enum { values }` + `ExtendedValue::Enum(String)` | 值约束、Arrow 映射为 Utf8 |
> | **UUID** | ✅ 已实现 | `ExtendedValue::Uuid([u8; 16])` | 16 字节原生存储、UUID 字符串解析 |
> | **Serial/Identity** | ✅ 已实现 | `ExtendedValue::Serial(i64)` | 自增 ID 类型 |
> | **Array/List** | ❌ 未实现 | - | 变通：用 Json |
> | **Struct/Map（有类型）** | ❌ 未实现 | - | 变通：用 Json |
>
> ### ⚠️ SQL DDL（部分 Stub）
>
> | 能力 | 状态 | 说明 |
> |------|------|------|
> | CREATE INDEX（运行时加索引）| ⚠️ **Stub** | `handle_create_index()` 接口层有，但**存储层未实现**（注释：暂时返回成功消息） |
> | ALTER TABLE（加列/删列）| ⚠️ **Stub** | `handle_alter_table_add_column()` / `drop_column()` 接口层有，但**存储层未实现** |
> | DROP TABLE/TRUNCATE | ⚠️ **Stub** | 接口层有，但**存储层未实现** |
> | CREATE VIEW | ❌ **未实现** | 完全没有 |
> | GRANT/REVOKE（SQL 级权限）| ❌ **未实现** | RBAC 在 vector 模块有，未接 SQL |
>
> ### 🔴 SQL DML（核心 Bug + 功能缺口）
>
> | 能力 | 状态 | 影响 |
> |------|------|------|
> | **多行 INSERT** | 🔴 **Bug（未修）** | `VALUES (..),(..)` 只插第一行（`extract_values_from_query` 只取 `rows.first()`），后续行**静默丢失** |
> | UPSERT / INSERT ON CONFLICT | ❌ **未实现** | 不能"存在则更新" |
> | UPDATE...FROM (JOIN) | ❌ **未实现** | 不能跨表更新 |
> | SQL 级事务（BEGIN/COMMIT）| ❌ **未实现** | API 层有事务，SQL 不支持 BEGIN/COMMIT 语法 |
>
> ### 🟢 SQL 查询（覆盖面好，复杂查询走 DataFusion）
>
> 三批边界测试验证：JOIN/聚合/GROUP BY/HAVING/DISTINCT/UNION/INTERSECT/EXCEPT/子查询/CTE/递归 CTE/窗口函数/CAST/CASE/函数/NULL 逻辑 — 全通。未测（大概率经 DataFusion 能用）：LAG/LEAP/NTILE、正则、JSON 操作符、深度嵌套子查询。
>
> ### 建议后续优先级（2026-07-11 更新）
>
> 1. **🔴 P0：修多行 INSERT 静默丢行 bug**（`extract_values_from_query` → 循环所有行）→ 数据丢失 bug，优先级最高
> 2. **🟡 P1：实现 DDL 存储层**（CREATE INDEX / ALTER TABLE / DROP TABLE）→ 当前是 Stub，需要存储层支持
> 3. **🟢 P2：UPSERT / UPDATE...FROM**→ 高级 DML 功能
> 4. **🟢 P2：SQL 级事务**→ BEGIN/COMMIT 语法支持
> 5. **🟢 P3：CREATE VIEW**→ 视图支持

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
- [x] 添加 `datafusion` 依赖到 Cargo.toml（复用 `datafusion::arrow` re-export，不单独依赖 arrow）
- [x] 配置 feature gate：`datafusion-integration`（默认关闭）+ 便捷开关 `sql-full`
- [x] 版本锁定：**datafusion 47 / arrow 55**（编译通过，edition 2024 兼容）
- [x] 编译测试：默认 features / `datafusion-integration` / `sql-full` 三套配置均编译通过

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
- [x] 简单 SELECT 查询测试（`datafusion_simple_select`）
- [x] WHERE 条件测试（`datafusion_where_filter`）
- [x] 投影 / 聚合 / JOIN 测试（`datafusion_projection` / `datafusion_aggregation` / `datafusion_join`）
- [x] 双路由测试（`router_simple_sql_goes_dsqp` / `router_join_goes_datafusion`）
- [ ] 基础性能测试（vs DSQP 直查）— 留待 Phase 4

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
