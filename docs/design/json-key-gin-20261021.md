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

## 8. 深化三项（同日收口，原挂账全部落地）

### 8.1 delta 尾块 GIN 行级剪枝

delta 尾块是 `ColumnarChunk`（`Compact`逐值载体），**无 posting 可建** → 走行级必要条件判定。

- 新增公共能力（`pks_common::storage_backend`，与建侧**同键空间**）：
  - `gin_keys_for_compact(&CompactValue, &mut Vec<String>) -> bool`——`false` =无法判定；
  - `gin_row_may_match(&CompactValue, keys, all) -> bool`——`all=true` 全含 / `all=false` 任含 / **无法判定恒true 保留**（方向安全：多查不少查）。
- 接线`pax_lazy_stream/stream.rs`：新helper `tail_keep_rows`（投影列序映射 + 行窗 + GIN 合成同一 keep 索引集，只重组一次；无过滤条件时零拷贝直返）。原`next_tail` 里`key_range` 行窗过滤与 GIN 合并为一次重组。
- 语义与块级 `GinPosting::candidate_set` **逐字一致**（all→交集、any→并集）。
- 锚定：`gin_probe_prunes_delta_tail_rows`——110 行（stable 100 + delta 10）→ `? 'a'` 剪至 55（delta 尾行剪掉 5个）；`?|` 全留；`?&` 交集空 → delta 尾行也剪光。**红绿举证**：临时停用行级判定后该测试立即失败（delta 尾行 200..209 全漏出）。

### 8.2 GIN 节 zstd（选择性压缩）

复用 VAR 段同款口径（`pax_io_v5::lanes::with_v5_zstd` + `zstd::bulk::compress(data, 3)`）：

- 新增块尾 magic `GINZ`（`GIN1` 裸存 / `GINZ` 压缩并存，向后兼容）；
- 载荷布局 `[raw_len u32][comp_len u32][zstd 流]`（section_len 语义不变，仍在 `block_len` 定界内由 CRC 覆盖）；
- 阈值 512B，负收益回退裸存（与 `try_zstd_var` 同口径）。
- 锚定：`tail_zstd_variant_roundtrip`（大 posting 压缩往返）+ `tail_small_posting_stays_raw`（小节裸存回退）。
- **踩坑**：`with_v5_zstd` 本身已返回 `io::Result<T>`，闭包再返 `io::Result` 时只需**一次** `?`（写 `})??;` → E0277双解包）。

### 8.3 EXPLAIN 候选率统计

- 新增 `pax_backend::utils::gin_prune.rs`：`gin_prune_snapshot/record/reset`，口径 = **行**（区别于 zone_map 的块）：`candidate_rows` 进入必要条件判定的行、`pruned_rows` 被剪掉的行。三个埋点同口径：lazy stable 块、delta 尾块、eager 块。放弃剪枝（posting 缺位/列投影外）的块**不计候选也不计剪掉**；key_range 行窗剪枝**不混入** GIN 剪枝率（两类剪枝互不污染）。
- DataFusion 侧挂 `PruningMetrics("gin_candidate_pruning")`（复用 DF 55 原生类型，其 display 语义「N total → M matched」正是倒排候选率）：
  - provider 取**扫描前基线** → eager 路径扫完立即按差值回填；lazy 路径剪枝在流消费期 → 只挂基线，由 `PksScanExec` 在**流尽时结算**（`AtomicBool` Once 门，多分区共消费一条流只回填一次）。
  - 无包含谓词时**不挂该指标**（EXPLAIN 不出无意义的 0 行）。
- 锚定：`gin_prune_metrics_tests.rs`——4096 行半键命中 → `pruned=2048 / matched=2048`；`?|`全覆盖 → `pruned=0`；无谓词 → 指标不存在。

### 8.4 顺带修的真缺口：包含谓词从未到达存储层

写候选率测试时探针计划树，发现 `inverted_index_selections` 恒空、`STORAGE SNAP=(0,0)`：JSON 包含谓词是 **ScalarFunction 形态**（`json_contains` / `jsonb_exists*`），`try_push_filter` 解析不出 `列 op 字面量` 三元组 → `supports_filters_pushdown` 一律返回 `Unsupported` → optimizer 直接把谓词挡在 `TableScan.filters` 之外（**与 Like 同款坑**，注释里记过前科）→ GIN 探测从未到达存储层，整条 C-2 剪枝链路在真实 SQL 面上是死的。

修法复用既有 Inexact 范式：`is_json_gin_udf(f)`（UDF 名表与 `InvertedIndexKind::from_udf_name` **同源**，不另立名单——两份名单漂移 = 剪枝静默失效）→ 声明 `Inexact`。存储层只拿它做**必要条件剪枝**、FilterExec 兜底终判，零正确性风险。

### 8.5 声明面活源性探针：把「剪枝是否真活着」固化成测试面

8.4 的断链能溜过去，根因是**所有 GIN 测试都从存储层/识别层自造夹具**，绕过了 `supports_filters_pushdown` 这一层。新增 `pks-datafusion/pks_provider/prune_aliveness_probes.rs` 固定验证口径：

**谓词必须从 SQL 进**（`supports_filters_pushdown` 声明 → optimizer 下推 → `scan(filters)` → 存储层埋点），判据用**存储层真实计数器**（`zone_map_snapshot` / `gin_prune_snapshot`）而非计划树形态——计数器为 0 = 该剪枝在 SQL 面上从未生效，无论计划树长得多么像对的。

三例：ZoneMap 范围谓词必须 `checked>0 && skipped>0`（实测活着）；GIN 包含谓词必须 `cand=4096 / pruned=2048`（修复前恒 `(0,0)`）；负向锚「无谓词时两类计数器全 0」（防快照是全局的、被别的查询污染后本文件正向断言全部不可信）。

探针上线当场抓出**两个夹具/口径缺陷**（都不在原计划内）：

1. **夹具真值不自洽**：`{"a": i}` + `json_contains(data, '{"a":1}')`——键空间对半分成立（GIN 剪枝计数漂亮地给出 2048/2048），但真值只在 `i==1` 命中、而 `i=1` 是奇数行 `{"b":1}` → 真实结果是 **0 行**。**教训：必要条件剪枝类能力的测试必须同时断言结果行数**，只断言剪枝/候选计数会把值错误的夹具放过去（GIN 只管「键 a 在不在」，值对不对是 FilterExec 的事，两者口径不重合）。两处夹具统一改 `{"a":1}` / `{"b":1}`。
2. **`?|` 求值侧与剪枝侧口径分裂（真正确性 bug，非测试问题）**：剪枝侧 `gin_probes_from_selections::parse_json_string_array` 认 JSON 字符串数组 `["a","b"]`；求值侧 `jsonb_functions::args_key_list` 只认 PG text-array `{a,b}`，其余落「单键」分支 → 整串当键 → 谓词恒 `f`。两头对同一谓词给出相反读法：剪枝认为「全覆盖不剪」、终判认为「全不匹配」→ **全键空间查询返 0 行（错值，不是漏剪）**。修法在 `args_key_list` 补 JSON 数组文本分支，与剪枝侧两函数逐字对齐；非字符串元素（PG text[] 不允许）判不可解析 → 走各 impl 的 `None` 兜底（any→f / all→t）。锚：`exists_family_anchored` +6 断言（含空 `[]` 与单键不回归）。

**教训二（口径纪律）**：谓词的「键列表/探测值怎么解析」在剪枝侧和求值侧各有一份实现时，**必然漂移**，且漂移方向取决于谁先写——剪枝侧解析失败会「不剪不漏」（安全但能力静默为零），求值侧解析失败会「恒 false」（**错值**，直接错杀查询）。凡有「剪枝/索引候选」与「终判求值」两个面的谓词，解析必须共用实现或互为对照测试。

## 9. 测试锚（更新）

| 面 | 文件 | 变化 |
|---|---|---|
| 键空间 + 行级判定 | `pks-common/storage_backend/gin_probe.rs` | +2（`gin_keys_for_compact` / `gin_row_may_match`） |
| v5 尾节编解码 | `pax_io_v5/gin_tail.rs` | +2（zstd roundtrip / 小节裸存回退） |
| lazy + eager 剪枝端到端 | `pax_backend/gin_stream_prune_tests.rs` | 4 → 5（+delta 尾块行级剪枝） |
| EXPLAIN 候选率 | `pks-datafusion/pks_provider/gin_prune_metrics_tests.rs` | 新增 2 |
| 声明面活源性探针 | `pks-datafusion/pks_provider/prune_aliveness_probes.rs` | 新增 3（ZoneMap / GIN / 负向锚） |
| 键列表解析口径 | `pks-sql-compat/src/jsonb_functions.rs` | `exists_family_anchored` +6（JSON 数组文本形态，对齐剪枝侧） |

回归：`pks-storage --lib` **1372 passed / 0 failed**（基线 1328，+44）；`pks-datafusion --lib --features sql-compat` 977 passed / 5 failed，**失败集为既有基线**（stash 后同树复跑 6 failed，含记忆已记的 `date_wide_window` / `probe_ctas_null_list`，另4 个非本轮面）。

## 10. 剩余挂账

- eager 共享直出在 keep 在场时整体禁用（可做按列混合：keep 列 gather、其余共享——收益/复杂度比低）。
- 热区 buffer 行（eager shell 第 3 步）无 posting，不参与 GIN 剪枝（行量级小，FilterExec 兜底）。
