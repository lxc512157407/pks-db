# JSON 键 GIN 倒排（C-2 存储层）设计定案

> 2026-10-21 | 提交链：6c82d052e（建侧+lazy 剪枝）→ d9809b6c0（连带构建修复）→ e4cbc0723（CREATE INDEX 语法通道）→ 本轮（eager 剪枝 + v5 序列化 + 路由面对齐）
> 关联：`docs/feature-inventory/pg-docs-baseline-audit.md` §七 C-2 / §八

## 1. 定位

PG `jsonb @> / ? / ?| / ?&` 与数组包含谓词的**键倒排索引**：posting 按「JSON 键/数组元素规范串 → 行主键」组织，扫描时按谓词探测得候选 PK 集，做**必要条件行掩码**（不候选必假可剪，候选行由 DataFusion FilterExec 兜底终判）。方向安全不变式：**候选集只许多（FilterExec 多算无害）不许少（少查 = 静默丢行）**。

## 2. 键空间（建/查单一实现）

`pks_common::storage_backend::gin_keys_for_row` / `gin_canonical_key`（`storage_backend/gin_probe.rs`）：

| 行形态 | GIN 键 |
|---|---|
| JSON 对象 | 各 top-level 键（裸名） |
| JSON 数组 | 各元素规范串：字符串**裸内容**；数值 f64 域文本（25 与 25.0 同键，对齐 PG numeric 等值）；布尔/null 字面串；嵌套数组**递归下钻** + 自身紧凑串 |
| 标量行 | 自身规范串（`? 'k'` / `@> '[25]'` 必要条件覆盖） |
| List 列（ColumnValue） | 同数组规则（Str 裸内容 / I64 / F64 / 嵌套递归） |

必要条件无漏性对 UDF 语义（`json_has_key` / `json_deep_contains`，`pks-sql-compat/src/jsonb_functions.rs`）逐臂核对：
- `? k`：对象键 / 数组字符串元素 / 标量串相等——三者的 GIN 键都在键空间。
- `@>` 对象探测：容器必为对象 → top-level 键存在性 = 封闭必要条件。
- `@>` 数组探测（全标量元素）：深包含 `(Array,scalar)` 递归臂 → 键空间递归下钻覆盖。
- 探测解析失败 / 空集（`{}` / `[]` / `?|` 空数组恒 false / `?&` 空数组恒 true）→ 不产探测（FilterExec 兜底）。

## 3. 物理形态与生命周期

- `GinPosting { key_to_pks: HashMap<String, Vec<i64>> }`，按列存 `ColumnBlock.gin`（与 zone_map 同范式）。
- **按 PK 索引（行身份）**：块内重排 / recluster / 软删不失效；deleted 行由扫描侧过滤。
- 构建漏斗：
  - `register_block` / `register_blocks_batch`（rotate v2/v3 / fallback / speculative / buffer flush / recluster 全路径；`PaxTable.gin_flags` 标记列，来自 `EntityDef.FieldDef.json_gin`，ADD/DROP COLUMN 同步维护）。
  - `load_blocks_v5` 盘载：**v5 块尾 GIN 节优先**（见 §5），缺节时按标记列 `compute_gin` 兜底重建。
  - 扫描 shell 按需补建（探测在场但 posting 缺位时，eager/lazy 两路径都有）。
- **不序列化也能跑正确性**：序列化（§5）是开库时延优化，不是正确性依赖。

## 4. 扫描消费（两路径同语义）

### lazy 流（`LazyChunkStream::fill_batch_stash`）
stable 块解出后 → 探测列 `compute_gin`（按需）→ `candidate_set`（`?|` 并集 / `?&`·`@>` 交集；多探测合取合并）→ 交集空整块跳过 / 非空候选集进 `lazy_block_chunk(gin_keep)` 行过滤（干净块共享直出在 keep 在场时禁用）。

### eager（`PaxBackend::scan_columns_pruned_with_gin` → `PaxTable::scan_columns_pruned_with_gin` → `scan_columns_impl(gin_probes)`）
差异仅一点：eager 的 `scan_columns_impl` 持 `&self`，posting 由 shell 在**表锁临界区内预建**（`scan_columns_pruned_gin__shell`）后传入；块循环内只读消费。干净块共享直出在 keep 在场时禁用（共享=全块行，与候选子集矛盾）。

### 探测管道（识别层，pks-datafusion）
`build_inverted_index_selections`（EXPLAIN 可见）→ `gin_probes_from_selections`（探测键 JSON 数组 / PG text-array 双形态解析；含转义/解析失败弃用）→ lazy 经 `lazy_chunk_stream` 新参传递 / eager 经 `as_any().downcast_ref::<PaxBackend>()` 直调（与 `lazy_chunk_stream` 同款模式）。keys_only / 投影外探测列丢弃（保守多扫）。

### 覆盖面诚实边界
- delta 尾块（写缓冲热行）无 posting，恒全量（FilterExec 兜底）。
- 非 PaxBackend 存储走 trait 原路径（探测弃用）。

## 5. v5 块尾 GIN 节（序列化）

追加在最后一个列帧之后、`block_len` 定界内（CRC 自然覆盖，consumed=block_end 不变）：

```text
[magic "GIN1" 4B][section_len u32（含 magic+自身）]
([col_idx u32][payload_len u32][payload])* × N
payload = [entry_count u32] ([key_len u32][key][pk_count u32][pks i64 × n])*
```

- 写侧 `write_pax_block_v5`：仅当块内有 posting 非空的列才追加——**未标记表字节面零变化**；键序排序输出（字节确定性）。
- 读侧两条路径（`read_pax_block_v5_inner` / frame_cached）帧循环后 `parse_gin_tail`：`pos == block_end` 放行（老格式/未标记表）；尾节 magic 不符或长度不闭合 = 帧漂移严格报错（与原 `pos != block_end` 同口径）；缓存命中列已带 posting 时只填缺位。
- 老**代码**读新**文件**会在 consumed 上错位——本仓格式纪律为同版本发布 + 全量迁移先例（plan46 v4→v5 120/120），可接受；posting 缺位自动兜底重建，无数据损坏面。

## 6. DDL 语法通道（两通道统一）

`CREATE INDEX ... USING gin (col)` / `DROP INDEX`：

| 通道 | 路径 | 行为 |
|---|---|---|
| DataFusion router | `handle_create_index` | `IndexType::GIN`（sqlparser 0.62 专用大写变体）→ **复用 `sql_compat::ddl::map_pg_index_method` 单一映射** → using="gin" |
| DSQP native | `sql_compat::lib_impl::ddl` | 同上（C-1 原挂点，gin 臂 2026-10-21 起**透传**，不再映射 fulltext——两通道同语义） |

引擎 `create_index_inner`（唯一权威）：
- 步骤 4.5 校验键列类型：**Json / Array / String 皆收**——SQL 面 `JSON`/`JSONB` 列设计上映射 `FieldType::String`（type_map "Json→Utf8"，存储统一按 JSON 文本存，GinPosting 的 Str 通道按文本抽键）；表达式键 / 数值列诚实拒绝。
- 步骤 5 同一 `schema_lock` 临界区翻转 `FieldDef.json_gin`（与索引登记同一次 entity_graph 持久化，原子生效）。
- `DROP INDEX` 对称回收（`still_covered` 判定：无其它 gin 索引覆盖同列才回收）。
- gist/spgist → "fulltext" 登记（内置倒排/BM25 等价物）；brin → None（ZoneMap 自动生效）；btree/hash 透传——全走同一 mapper。

## 7. 测试锚（21+6+6+4）

| 面 | 文件 | 数 |
|---|---|---|
| 键空间规范化 | `pks-common/storage_backend/gin_probe.rs` | 4 |
| posting 构建/探测 | `pks-storage/columnar_store/block/block_gin.rs` | 8 |
| v5 尾节编解码 + 块 roundtrip | `pax_io_v5/gin_tail.rs` | 6 |
| lazy 流剪枝端到端 | `pax_backend/gin_stream_prune_tests.rs` | 4（含 eager） |
| 探测转换 | `pks-datafusion/pushdown_range.rs` | 6 |
| DDL 语法通道 | `pks-datafusion/index_tests.rs`（建/删往返 + gist/spgist/brin 对齐） | pax of 31 |
| C-1 映射语义更新 | `pks-sql-compat/c_index_am_tests` | 4 |

## 8. 挂账（明确不做 / 后续可选）

- eager 共享直出在 keep 在场时整体禁用（可做按列混合：keep 列 gather、其余共享——收益/复杂度比低，挂账）。
- delta 尾块 GIN（写缓冲行量级小，FilterExec 兜底足够）。
- GIN 节 zstd 压缩（posting 高度可压，收益待测）。
- EXPLAIN 展示探测命中统计（候选率可观测性）。
