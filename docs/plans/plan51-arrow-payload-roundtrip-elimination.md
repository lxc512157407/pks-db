# plan51：Arrow 载荷往返税消除与三文档对齐

> 背景：两份外部分析（出口 Arrow、入口反序列化）与代码实现逐条核验后的交付物。
> 日期：2026-09-19
> 基线：commit f81a0861

---

## 一、核验总表：已实现 vs 真实缺口

### 1.1 已实现清册（分析当建议提的，代码里已有）

| # | "捷径"断言 | 代码现状 | 证据 |
|---|-----------|----------|------|
| 1 | Arrow 入口 `data_arrow` | ✅ 已实现且 CTAS 四层往返已消除 | `router.rs:629-637` 注释明确"2026-09-15 协议二进制化，替代 NDJSON 中转"，链路 RecordBatch→IPC→base64→BulkInsert 解码全程无 JSON 树 |
| 2 | 指纹缓存 | ✅ 比分析更强 | `dispatch.rs:397` 命中时跳过**整个执行**直接返回缓存结果（不只跳过解析） |
| 3 | 安全前置 | ✅ 顺序正确且注释明确 | 字节门(`dispatch.rs:124`)→解码(`insert.rs:51`)→行数门(:77)→RLS(:95)→归属盖章(:111)→写入(:147)，`insert.rs:37-41` 写明"安全机制对二进制载荷同等生效，零绕过" |
| 4 | 批量快路径 | ✅ 存储层已有 | ≥8192 行走 `bulk_insert_columnar` 直灌列写（`backend_impl.rs:331-341`），跳过 bitcask |
| 5 | simd-json | 半实现 | 依赖已在 `pks-mcp/Cargo.toml:35`，但只给了 SQL 入口（`http_sql.rs:68`），DSQP 入口未用 |
| 6 | 字段名→列 ID 缓存 | ❌ DSQP 层缺失 | `table_keys` 只是 DataFusion 按表失效用 |

### 1.2 真实缺口（2026-09-19 四轮修订：A 项改写）

| # | 缺口 | 税 | 证据 |
|---|------|-----|------|
| A | **DSQP select 出口三重转换税（P0，四轮修订改写）** | `PaxBlock 列块 → scan_rows 行旋转(CompactValue) → HashMap<String,Value> → (arrow 时)再转列`；列式优势在出口段被吃掉 | `pax_blocks.rs:281 scan_rows` + `arrow_util.rs:10 encode_data_arrow(HashMap行)`。~~原表述"RecordBatch→JSON行→重建"为幻影链~~（见 §2.1 判定） |
| A' | **出口无字节门（独立成立，无论 A 与否）** | 大结果集 arrow 编码 base64 无界膨胀 | `dispatch_post.rs:288` 编码处无任何大小检查 |
| B | **入口降级税（P1）** | `decode_data_arrow` 降级成 `Vec<HashMap<String,Value>>`，未直灌列写 | `arrow_util.rs:148` + `insert.rs:67` 汇合到普通 insert 管线 |
| B' | **DSQP 入口 JSON 树（P1，收益受限）** | 两条入口都先建 `serde_json::Value` 树 | `http_dsqp.rs:178` + `rmcp_engine.rs:132-133`；`DsqpRequest.data` 本身是 `Value`（`request.rs:28`） |
| D | **出口 Arrow 小结果开销（P2）** | 小结果请求 arrow 也会付 schema/IPC 固定成本 | `dispatch_post.rs:281` 无大小路由 |
| E | **字段名→列 ID 缓存（P2）** | DSQP 层无此缓存，每次按字符串查 schema | `table_keys` 仅 DataFusion 用 |

---

## 二、P0：DSQP select 出口列式直通（四轮修订改写）

### 2.1 幻影链判定（2026-09-19 四轮修订，防后人重蹈）

~~原 P0 声称的双重往返链~~：`DataFusion RecordBatch → record_batches_to_rows(JSON 行) → encode_data_arrow 重建`。逐段实证后**这条链不存在**——它是两个不同请求路径的半截链拼接（AUDIT-SOP 铁律 2"sink 看起来可达 ≠ 链路存在"的原始案例重演）：

1. **DSQP Select/Aggregate 根本不走 DataFusion**：`aggregate/mod.rs:50-52` 直接 `storage.scan/scan_filtered` 行式扫描；select 同理。`dispatch_post.rs:288` `encode_data_arrow(&response.data)` 的数据源是 **HashMap 行（存储行式扫描产物）**——该路径上从无 RecordBatch，HashMap→Arrow 是**单次必要转换**，非"重建"。
2. **`record_batches_to_rows`（`arrow_conv.rs:1529`）的真实调用者是 SQL 入口**（`sql_http_handler.rs:112/212` → `execute_rows`）与 copy_engine（`copy_engine.rs:443/759`）——而 SQL 入口的 `SqlResponse` 不走 `dispatch_post`，没有 `response_format=arrow` 能力。
3. **唯一真实的 RecordBatch→data_arrow 场景（内部 CTAS）已是直通**：`router.rs:561` `df.execute_stream()` 收 batches → `:638-711` 直接 IPC→base64 填 `data_arrow`，从不过 JSON 行。

> 教训：第一轮子代理报告"DF 的 RecordBatch 出口立即转 JSON"与"DSQP 出口 encode_data_arrow"分属两条请求路径，拼接前未验证"同一请求"。凡"链路优化"类计划，必须先证明链路上每一段属于**同一个请求生命周期**。

### 2.2 真实问题：DSQP select 出口三重转换

```
PaxBlock 列块（typed Vec / Shared Arc）
    ↓ scan_rows (pax_blocks.rs:281)          ← ① 列→行旋转，逐值物化 CompactValue
Vec<Row>
    ↓ executor 组装                          ← ② CompactValue → HashMap<String, serde_json::Value>
HashMap 行
    ↓ encode_data_arrow (arrow_util.rs:10)   ← ③ (arrow 请求时) 行→列重建 + IPC + base64
data_arrow
```

列式存储的优势在出口段被三重转换吃掉。而消除它的**零拷贝能力链已全部存在**（plan27/32 落地）：

- `scan_columns_impl`（`pax_table_scan.rs:461`）产出 `ChunkColumn::Shared`（干净块 Arc 直引 PaxBlock 列 buffer）
- `columnar_chunk_into_record_batch`（`arrow_conv.rs:637`）消费型零拷贝（`Buffer::from_vec` 所有权移交 / `from_custom_allocation` Arc 包装）
- DataFusion 路径已在用这条链——**只差"DSQP select 的 arrow 响应走 scan_columns 列式出口"一跳接线**

### 2.3 方案（存储列式直通）

**条件限定**（全部满足才启用）：

1. **请求 `response_format=arrow`** 且操作为 Select/Aggregate
2. **表在 PaxBackend 且列式扫描可行**（bitcask 热区命中/行存后端 → 退回现有路径）
3. **无改写型 on_result 钩子**（钩子消费 HashMap 行，见 2.3.1 分型）

**执行路径**：条件满足时 select 不走 `scan_rows`，改走 `scan_columns` → `ColumnarChunk` → `columnar_chunk_into_record_batch` → IPC/base64 直出；`response.data` 保持空数组（协议 v1.6 语义：arrow 时 `data` 为空）。投影/过滤仍由存储层完成（`scan_columns_impl` 本就支持投影列 gather，`pax_table_scan.rs:469-482`）。

**2.3.1 on_result 钩子分型（保留自二轮修订，触发场景不变——钩子仍在响应组装后跑）**

| 钩子 | 行为 | 类型 |
|------|------|------|
| `MaskingHook` | `rows.iter_mut()` 直接改值为 `"***"`（query_hooks.rs:43-50） | **改写型** |
| `ColumnSecurityHook` | `filter_row(row, ...)` 按 `&mut` 移除不可见列（column_security_hook.rs:33-42） | **改写型** |
| `QueryAuditHook` | 只调 `self.audit`，不动 rows（query_hooks.rs:17 挂 on_query） | **只读观测型** |

能力标记 `mutates_result()` **默认 true（fail-closed）** 设计保留（二轮修订的设计决策不变：默认 false = 忘声明的改写钩子被直通跳过 = fail-open）。但注意四轮修订后的新含义：改写型钩子的**改写对象是 HashMap 行**，列式直通路径上没有这个中间态——所以有改写型钩子时必须退回三重转换路径让钩子生效，这不是性能取舍而是安全语义。

**2.3.2 P0 分阶段（四轮修订重定义）**

- **P0-a（实验室）**：on_result 消费者为空时直通（生产 ColumnSecurityHook 在 `state.rs:679/721` 有装配点，生产收益可能为零——价值是验证管线正确性）
- **P0-b（生产）**：`mutates_result` 标记合入 + **列级安全语义前移**（ColumnSecurityHook 的列裁剪本质是投影过滤，可在 scan_columns 投影层等价实现——需安全审查确认语义等价后才能让"有列级安全策略"不再阻塞直通）
- **P0 前置（四轮新增，最关键）**：**盘点 `response_format=arrow` 出口的真实消费者**。`payload_formats` feature 默认关、内部 CTAS 不走出口编码、SQL 入口无此能力——若无外部消费者，本项整体降级为"能力储备"，仅做 P0-a 实验室验证 + 字节门（A'），不投入 P0-b

**2.3.3 出口字节门（A'，独立成立，优先级提到 P0-a 之前）**：`dispatch_post.rs:288` 编码处无任何大小检查——无论直通与否，现状大结果集 arrow 编码就可能无界膨胀。编码后检查 base64 长度，超 `MAX_DATA_ARROW_B64_LEN`（`validate.rs:120`）同值对称阈值时回退 JSON（`data_arrow` 缺省，客户端按协议读 `data`）。这是**独立真优化**，不依赖 P0 任何阶段。

**回退开关**：`[performance] arrow_response_direct = true/false`，默认 true；关闭后走原三重转换路径。

### 2.4 验收标准

| 指标 | 标准 |
|------|------|
| 功能等价性 | 列式直通 vs 三重转换，返回行数、列名、值完全一致（含 null/Decimal/Timestamp 边界） |
| **列序一致性**（三轮修订保留） | 直通路径 Arrow 列序 = 三重转换路径列序（`encode_data_arrow` 有 `keys.sort()` 字典序）；直通编码前按列名排序，保证按列位置取值的客户端不错位 |
| 宽表性能 | dsqp_e2e_bench 宽表用例（10 列 × 10k 行）arrow 出口延迟 ≤ 0.8×现状（消除行旋转+HashMap 中间态） |
| 安全不退化 | 有改写型钩子时退回三重转换路径；未声明 `mutates_result` 的新钩子同样退避（fail-closed） |
| 出口字节门 | 编码后 base64 超对称阈值回退 JSON，不 OOM |
| 回退开关 | `arrow_response_direct=false` 时输出与改动前逐字节一致 |
| 入口 64MB 门 | `MAX_DATA_ARROW_B64_LEN`（`validate.rs:120`）仍生效 |

---

## 三、P1：入口 Arrow 直灌列写（消除降级税）

### 3.1 问题描述

`arrow_util.rs:148` 的 `decode_data_arrow` 把 Arrow 列式**降级**成 `Vec<HashMap<String, Value>>`：

```rust
pub fn decode_data_arrow(b64: &str) -> Result<Vec<HashMap<String, Value>>> {
    let bytes = base64::decode(b64)?;           // base64 → bytes
    let mut reader = StreamReader::try_new(...)?; // IPC → RecordBatch
    // 逐 batch、逐 row、逐 cell 转成 HashMap<String, Value>
    while let Some(batch) = reader.next()? {
        for row_idx in 0..batch.num_rows() {
            let mut row = HashMap::new();
            for col_idx in 0..batch.num_columns() {
                let val = extract_value(batch.column(col_idx), row_idx)?;
                row.insert(field_names[col_idx].clone(), val);
            }
            rows.push(row);
        }
    }
    rows
}
```

与 JSON 路径在 `insert.rs:67` 汇合后，走普通 `insert_many_with_txn`。

### 3.2 方案

~~路径 A：对接 `execute_columnar_insert`~~ **（2026-09-19 审查后废弃——存储目标错配）**：
`execute_columnar_insert`（`columnar_write.rs:91`）写入的是**独立的 `columnar_tables()` ColumnarStore**，
而 BulkInsert 正常写入 `self.storage`（PaxBackend，经 `persist_insert_batch` → `insert_many_with_txn`，
`insert.rs:396-412`）。按原方案"在 dispatch 识别 BulkInsert+data_arrow 时路由到
`execute_columnar_insert`"会把数据写进另一个存储引擎——主存储查不到该批数据，等于数据丢失。
**禁止任何形式的该路由**。

唯一路径（原路径 B，现升级为唯一方案）——对接存储层 `bulk_insert_columnar`（`pax_backend/backend_helpers.rs`）：

- **安全衔接（关键，2026-09-19 补）**：`bulk_insert_columnar` 是存储层函数，**不感知 RLS/归属章**。调用点必须落在 `insert.rs:147`（`persist_insert_batch` 写入那一步）的**替换**，而不是从 `:51` 解码后直接跳存储层。即：安全关卡（行数门 :77 → RLS :95 → 归属盖章 :111）仍在 `insert.rs` 内对解码后的行完成，只把最后"行数组 → insert_many_with_txn"换成"行数组 → 转列 → bulk_insert_columnar"。禁止任何"识别大批次就提前跳到存储层"的捷径——那会绕过 RLS 与归属章
- **替换点限定**：仅替换 `persist_insert_batch`（`insert.rs:396`）**自动提交分支**（`transaction_id() == None`）内部实现；显式事务分支（`buffer_insert` 缓冲，COMMIT 刷盘）**不动**——事务缓冲是工作集语义（plan41.1 批次D），直灌列写会破坏 read-your-writes
- **自动列写窗口复用**：存储层已有 `BULK_THRESHOLD = 8192`（`pax_backend/backend_impl.rs:331`）大批量直灌列写（跳过 bitcask）窗口，且**已含"无活跃事务"守卫**（`backend_impl.rs:337` `!has_active_txn`）——入口直灌只需把行安全关卡走完后送到 `insert_many_with_txn`，存储层窗口自动生效，**无需在 executor 层再设阈值**（避免双重阈值漂移）
- **回退开关**：`[performance] arrow_entry_columnar = true/false`，默认 true；关闭后走原 HashMap 行 → insert_many 路径

### 3.3 安全顺序（不变）

```
① 字节门 (dispatch.rs:124) → ② 解码 (insert.rs:51) → ③ 行数门 (:77) → ④ RLS (:95) → ⑤ 归属盖章 (:111) → ⑥ 写入 (:147，路径 B 仅替换此步的内部实现)
```

### 3.4 验收标准

| 指标 | 标准 |
|------|------|
| 结果等价 | 与 JSON 路径写入的数据在存储层完全一致（可抽样校验） |
| 安全不退化 | 所有安全关卡仍在解码后、写入前执行 |
| **RLS 等行数** | RLS 过滤后的行数与 JSON 路径完全一致（租户 A 无法借 Arrow 载荷多写一行） |
| **归属章保留** | 归属章注入的 `_pks_owner` 系统列在 Arrow 路径写入的行中同样存在 |
| 行数门 | 10k 行门（`MAX_BULK_INSERT_ROWS`，`insert.rs:77`）仍生效 |
| 回退开关 | `arrow_entry_columnar=false` 时写入结果与改动前基线一致 |
| 性能 | 大批次（≥8k 行）Arrow 入口比 JSON 入口快 ≥30%（消除降级转换） |

---

## 四、P1：DSQP 入口 simd-json 复用（四轮修订：降级为"benchmark 前置、可能自我否决"）

### 4.0 定位修正（2026-09-19 四轮修订）

上帝视角审查发现本项收益面先天受限：**16MB 级大 body JSON bulk_insert 本身是次优路径**——大载荷的正确姿势是 `data_arrow`（已实现，跳过整棵 JSON 树）。给一条应被 Arrow 载荷替代的路径提速 parser，是给夕阳路径铺路。因此本项**不承诺落地**：选型 benchmark 前置，若数据显示 DSQP 入口 body 分布以小请求为主（大请求已走 data_arrow），则 simd-json 复用**自我否决**，只保留 SQL 入口现状。

### 4.1 问题描述

DSQP 入口（`http_dsqp.rs:178`、`rmcp_engine.rs:132-133`）用标准 `serde_json` 解析：

```rust
let mut v: serde_json::Value = match serde_json::from_str(body) {
    Ok(v) => v,
    Err(e) => return Err(...),
};
```

### 4.2 方案

`simd-json` 依赖已在 `pks-mcp/Cargo.toml:35`，SQL 入口（`http_sql.rs:68`）已在用。

复用到 DSQP 入口：

```rust
use simd_json::serde::from_slice;
let mut v: serde_json::Value = match from_slice::<serde_json::Value>(body.as_bytes()) {
    Ok(v) => v,
    Err(e) => return Err(...),
};
```

### 4.3 方案（大小阈值路由）

**前置任务（选型 benchmark）**：换解析器前先用真实 DSQP 请求测 serde_json vs simd-json 在不同 body 大小（512B / 4KB / 64KB / 1MB / 8MB）下的延迟，用数据定阈值，不拍脑袋。

**路由策略**（依据 benchmark 数据调整）：

```
body < 阈值（初值 4KB，benchmark 后定） → serde_json（simd-json 小输入有 SIMD 初始化开销，可能负收益）
body ≥ 阈值                            → simd-json::serde::from_slice
```

**回退开关**：`[performance] dsqp_simd_json = true/false`（false = 全走 serde_json，与现状一致）。

### 4.4 验收标准

| 指标 | 标准 |
|------|------|
| 大 body 延迟 | 宽表 JSON bulk_insert（10 列 × 10k 行）解析延迟 ≤ 现有 serde_json 的 70% |
| 小请求不回归 | 单行 insert/select P99 增幅 ≤ 5%（阈值路由保证小请求仍走 serde_json） |
| 兼容性 | 现有 DSQP 请求全部兼容（simd-json 与 serde_json 语义差异用现有请求回放验证） |
| 回退开关 | `dsqp_simd_json=false` 时行为与现状一致 |

---

## 五、P2 项

### 5.1 DsqpRequest.data 的 RawValue 延迟解析

- **问题**：`request.rs:28` 定义 `pub data: Value`，无借用反序列化
- **定位（2026-09-19 修正）**：`DsqpRequest` 是公共协议类型，`data: Value` 改 `Box<RawValue>` 会传导到 pks-mcp/pks-executor/pks-sql-compat/SDK——**这是协议 v1.7 候选，移出 plan51 范围**，独立评估
- **plan51 内可做的替代**：不改协议类型，只在解析层（`http_dsqp.rs` / `rmcp_engine.rs` 内部）用 RawValue 延迟到操作分发后再解析 data——协议零变化，收益打八折但零破坏

### 5.2 字段名→列 ID 缓存（DSQP 层）

- **问题**：每次请求按字符串查 schema，无缓存
- **方向**：新增 `SchemaCache` 结构，按表缓存字段名→列 ID 映射
- **失效机制（2026-09-19 修正）**：当前 `table_generations` 仅 DML/事务路径 bump（`dispatch_post.rs:407`、`transaction.rs:180/287/292/386/529`），**DDL 路径不 bump**，无法复用做细粒度失效。第一版**直接全量清空**（每次 DDL 后清空所有表的缓存），后续优化可考虑在 DDL 路径补 bump 或引入独立的 schema version

### 5.3 出口 Arrow 小结果路由阈值

- **问题**：小结果请求 arrow 付 schema/IPC 固定成本可能比查询还慢
- **方向**：在 `dispatch_post.rs:281` 加行数/字节下限（如 <100 行或 <1KB 回退 JSON）
- **前置条件**：P0 落地后的 benchmark 数据（P0 直通 vs JSON 的交叉点即阈值）

### 5.4 嵌入式 RecordBatch API（四轮修订：降级为设计前置）

- **原方向**：`PksDb::execute_arrow() -> PksResult<Vec<RecordBatch>>`，复用 P0 直通产物，零 IPC、零 base64
- **现实约束（四轮修订补）**：①主要嵌入式消费者是 Python ctypes SDK（`audiences.md:134`）——Rust `RecordBatch` 无法过 C ABI，跨语言兑现需要 Arrow C Data Interface（FFI_ArrowArray），是一块**新工程**而非"加一个方法"；②Rust 调用方可以直接依赖 `pks-datafusion` crate 拿 RecordBatch，自建 API 的边际价值集中在"不想引 DataFusion 依赖的轻量嵌入式"这一窄受众
- **处置**：降为**设计小节前置**（评估 FFI 面与受众），不随 P0/P1 排期；若 P0 消费者盘点（§2.3.2）发现无外部 arrow 出口消费者，本项一并冻结

---

## 六、远期观察（需负载证据，不排期）

| 项 | 说明 | 立项前提 |
|----|------|----------|
| HTTP 内容协商 | `Accept: application/vnd.apache.arrow.stream` 消 base64 1.37x | 先测 HTTP 批量吞吐 |
| msgpack / cbor | 二进制紧凑协议 | 先测小请求压缩率收益 |
| Arrow Flight / gRPC | 专用列式传输 | 先测与 IPC 延迟差异 |
| 协议 v1.7 RawValue | `DsqpRequest.data: Value` → `Box<RawValue>`（§5.1 拆出） | v1.7 评估窗口 |

---

## 七、基准口径纪律

所有性能结论**必须双口径标注**：

| 口径 | 定义 | 典型数字 |
|------|------|----------|
| 存储微基准 | 直接调用 PaxBackend/Bitcask API，不含 DSQP 解析 | 1.9µs（`roadmap.md:1481` 脚注） |
| dsqp_e2e_bench 端到端 | DSQP JSON 请求 → PksDb::execute() → 存储 → 可读写 | 500ns INSERT（`dsqp_e2e_report.md:69`） |

引用 1.9µs/4.1µs 等数字时，必须注明"不含 DSQP 解析"。

---

## 八、三文档对齐记录（2026-09-19 已执行）

### 8.1 architecture.md

| 行号 | 原内容 | 改后 | 状态 |
|------|--------|------|------|
| :72 | 13 挂载点 | 已是 13（准确） | ✅ |
| :136 | 10 个钩子挂载点 | 13 挂载点（写 10+读 3） | ✅ 已改 |
| :338 | 10 挂载点 | 13 挂载点 + 16 适配器清单 | ✅ 已改 |
| :808 | 10 挂载点 + 后续增补至 17 | 13 挂载点 + 16 个适配器 + 接线 12/13 | ✅ 已改 |
| :72 | 16 个 impl PksHook | 已是 16（准确） | ✅ |
| 序列化边界章节 | 只提 JSON/DSQP/SQL | 补 Arrow 出入口现状（含 CTAS 直灌已消四层往返） | ✅ 已补 |
| :218/:393 | retention"未实现" | 已实现（start_retention_gc，plan52 核验发现） | ✅ 已改 |

### 8.2 roadmap.md

| 行号 | 原内容 | 改后 | 状态 |
|------|--------|------|------|
| :188 | 27ns 点查 | 25ns（与 :1492/:1501 一致）+ 补数据量级 | ✅ 已改 |

### 8.3 dsqp.md

| 行号 | 原内容 | 改后 | 状态 |
|------|--------|------|------|
| :1130-1165 | Arrow 协议段 | 已是准确 | ✅ |
| :1396-1455 | 指纹缓存段 | 补实现注记：`dispatch.rs:397` 命中跳过整个执行 | ✅ 已补 |

---

## 九、测试策略（2026-09-19 补，吸取外部评审；四轮修订同步 P0 新语义）

| 测试类型 | 内容 | 覆盖项 |
|:---|:---|:---|
| 单测 | 列式直通（scan_columns→RecordBatch）vs 三重转换（scan_rows→HashMap），解码后行/列/值等价；`mutates_result` 默认 true 的 fail-closed 断言 | P0 |
| 集成 | 同一查询双路径（直通/回退）返回行数、列名、列序、值一致 | P0 |
| 安全 | RLS 过滤行数一致 / `_pks_owner` 归属章在 Arrow 路径同样存在 / MaskingHook·ColumnSecurityHook 生效时直通退避 | P0/P1 |
| 性能 | dsqp_e2e_bench 宽表用例，双口径标注（§七） | 全部 |
| 回归 | 回退开关关闭后与 baseline 逐字节/逐行一致 | P0/P1 |
| 边界 | 空结果、单行、超 64MB、含 null、Decimal/Time/Timestamp、unicode 转义、bitcask 热区命中（应回退）、行存后端（应回退） | P0/P1 |

## 十、性能基线快照（改动前必跑，防"感觉快了"）

每项改动落地前，先记录当前基线（dsqp_e2e_bench，双口径标注）：

| 用例 | 基线指标 |
|------|---------|
| 宽表查询 Arrow 出口（现状 = 三重转换路径：scan_rows→HashMap→重建） | 10 列 × 10k 行 select，`response_format=arrow` |
| 宽表查询 JSON 出口 | 同上请求默认 json（对照） |
| 入口 JSON bulk_insert | 10 列 × 10k 行 |
| 入口 Arrow bulk_insert（现状 = HashMap 降级路径） | 同上数据 `data_arrow` |
| DSQP body 解析 | 512B / 4KB / 64KB / 1MB / 8MB 五档（simd-json 选型 benchmark 复用；若大请求已走 data_arrow 则本档预期样本稀少） |
| **P0 前置：arrow 出口消费者盘点** | grep 客户端/demo/bench 对 `response_format=arrow` 的真实调用点——为零则 P0 整体转"能力储备"，只做字节门（A'）+ P0-a 实验室 |

## 十一、协议不变声明

plan51 全部条目是**纯实现优化，不改协议**：`response_format=arrow` 与 `data_arrow` 均已在 dsqp.md v1.6（载荷格式协商段，:1130-1165）定义；本计划只消除实现层的往返税，wire 格式零变化。唯一例外是 §5.4 `execute_arrow`——嵌入式进程内 API，新增方法不动 wire 协议；以及 §5.1 RawValue——已拆出为 v1.7 候选，不在本计划。

## 十二、与其他 plan 的关系

| plan | 关系点 |
|------|--------|
| plan40 | §2.3 `mutates_result` 能力标记是 plan51 交付物（plan40 现无此设计，on_result 统一"可改写"）；落地后回写 plan40 文档。P0-a 阶段不依赖该标记 |
| plan52 | 本文是 plan52 P2 性能项的细化执行册；plan52 的"投机列拼装需负载证据"门控同样约束本文 §六远期项 |
| plan41 | 性能基线快照（§十）复用 plan41 的 dsqp_e2e_bench 基座 |

---

## 十三、交付检查

- [x] 核验总表带 file:line 证据
- [x] P0/P1/P2 各项带验收标准
- [x] 基准口径纪律声明
- [x] 三文档对齐记录完整
- [x] git diff --stat 自查（仅 plan51/plan52 + 3 文档，未碰 .rs/Cargo.toml/同事 WIP）
- [x] 2026-09-19 二轮修订：外部评审（DeepSeek）10 条建议核验后选择性吸收——采纳 8 条（钩子分型/出口字节门/回退开关/安全衔接/阈值路由/测试策略/基线快照/RecordBatch API 提前），纠正 1 条（mutates_result 默认值方向：false 会 fail-open，改默认 true），驳回 1 条（"误伤 QueryAuditHook"论据不实——QueryAuditHook 挂 on_query 非 on_result，且当前 on_result 仅两个消费者均为改写型，P0-a 阶段零误伤）
- [x] 2026-09-19 三轮修订（上帝视角审查收编）：①废弃 P1 路径 A——`execute_columnar_insert` 写独立 ColumnarStore 非 PaxBackend，按原方案路由 = 数据丢失；②§5.2 删除"复用 table_generations 做 DDL 失效"——DDL 路径不 bump generation（仅 DML/事务 bump），改为第一版全量清空；③验收标准补列序一致性——`encode_data_arrow` 有 `keys.sort()`，直通必须复刻排序语义；④P0-a 定位明确为实验室模式，生产收益在 P0-b
- [x] 2026-09-19 四轮修订（幻影链推翻 + 真方向改写）：①**P0 原链路判定为幻影**——"DF RecordBatch→JSON行→重建"是两条请求路径（SQL 入口 execute_rows 与 DSQP 出口 encode_data_arrow）的半截链拼接，DSQP Select/Aggregate 实走 storage 行式扫描（aggregate/mod.rs:50），真实 RecordBatch→data_arrow 场景（内部 CTAS）已直通（router.rs:638-711）；②P0 改写为**存储列式直通**（scan_columns→ChunkColumn::Shared→columnar_chunk_into_record_batch，plan27/32 零拷贝链只差 select arrow 出口一跳接线）；③新增 **P0 前置消费者盘点**——arrow 出口无真实消费者则 P0 整体转能力储备；④出口字节门（A'）独立成立、优先级提前（现状出口无任何大小检查，与直通无关的真优化）；⑤simd-json 降级为"benchmark 前置、可能自我否决"（大载荷正确路径是 data_arrow，给次优路径提速价值存疑）；⑥§5.4 execute_arrow 降为设计前置（ctypes/C ABI 过不了 RecordBatch，跨语言需 Arrow C Data Interface 新工程；Rust 方可直接用 pks-datafusion crate）

## 十四·五、实施记录（2026-09-19 首轮落地）

### 消费者盘点结论（P0 前置，§2.3.2 门控触发）

grep 全仓（SDK/tests/benches/demos）确认 `response_format=arrow` 出口**无外部消费者**：Python SDK（`SDK/python/pksdb/__init__.py`）零 arrow 引用；benches 零引用；仅 2 个协议一致性测试（`dsqp_release_gate_intent_e2e_tests.rs:731` / `dsqp_spec_e2e_conformance_batch2_tests.rs:409`）与内部 CTAS（不走出口编码）在用。且 `payload_formats` feature **默认关闭**（workspace Cargo.toml"默认关闭，按需启用"）。按 §2.3.2 判定：**P0（列式直通）整体转能力储备，本轮不实施**；§5.4 execute_arrow 同步冻结。

### 已落地项

| 项 | 改动 | 验证 |
|----|------|------|
| **A' 出口字节门**（§2.3.3，独立真优化） | `arrow_util.rs` 新增 `MAX_DATA_ARROW_B64_LEN`（与入口 validate.rs 同式 64MB×1.37，对称性由单测钉死）+ `encode_data_arrow_bounded(data, max)`；`dispatch_post.rs` 编码点改调 bounded——超限 `data_arrow` 缺省回退 JSON，不引入新错误码 | `a_prime_gate_symmetric_with_entry_gate`（双门同值）+ `a_prime_gate_over_limit_returns_none`（超限 None/边界含）双测绿 |
| **P1 入口直灌**（§3.2 唯一路径） | `insert.rs persist_insert_batch` 自动提交分支：批内重复 key 显式 `DuplicateKey`（对齐 PG COPY FROM 默认语义）→ `values_to_compact` 转列序 → **V3 布局配对检查** → 全配对走 `insert_many_binary`（PaxBackend ≥8192 自动直灌列存 / Bitcask L3 分批批量 journal），任一不配对整批降级原 `insert_many_with_txn`（语义零变化）。显式事务分支（工作集缓冲）不动 | `p1_batch_duplicate_key_rejected` / `p1_columnar_insert_roundtrip` / `p1_existing_key_still_rejected` 三测绿；`dual_channel_alternating_writes_no_overwrite` 修复后绿 |

### 实施中发现并修复的存储层隐患（重要）

直灌首版把所有自动提交 insert 压到 bitcask V3 二进制路径后，`dual_channel` 回归**实锤数据损坏**（值全空）：**bitcask 序列化 encode 按 CompactValue 运行时类型写裸字节（`row_codec.rs encode_v3_value`），decode 按 schema FieldType 读（`fast_scan.rs decode_v3_typed`）——类型不匹配（如 String 写 I64 列）时布局错位（encode 4B len+bytes vs decode 8B 定长），静默损坏**。原路径（pax buffer JSON）对类型不匹配宽容保留（dual_channel 契约：热区阶段原样可见），pax rotate 列存构建时才标 null（`pax_table_write.rs`"不能静默清零"注释）。修复 = `v3_layout_compatible` 逐值白名单（I64↔I64/F64↔F64/Bool↔Bool/变长↔Str/任意↔Null；U64/Json/Decimal128 一律降级），不配对整批回老路。**既有隐患提示**：直连 BitcaskBackend 的调用方（如 audit_log.rs:439）自行构造 CompactValue 时若与 schema 类型不符，同样会触发该错位——属存储层 pre-existing 面，本修复在 executor 主路径设卡兜住，存储层根治（encode/decode 同源化）另行立项评估。

### 遗留（按四轮修订定位，不本轮排期）

### 二轮实施（2026-09-19，用户裁定三条全部转实施——"没建好的能力自然没人用"循环论证纠正）

> 用户裁定：P0 是标准数据库能力不是锦上添花、simd-json 与阈值不能基于假设放弃、
> §5.2/§5.3 在 P0/simd-json 后跟上。三条全部实施，阈值实测定。

| 项 | 实现 | 验证 |
|----|------|------|
| **P0 列式直通** | ①`arrow_util.rs chunks_to_arrow_b64`：ColumnarChunk → Arrow 列直组（I64/F64/Bool/Str 四类白名单 owned+Shared 变体、列名字典序对齐老路径 `keys.sort()` 契约、Compact 回退列/混型/chunk 间 schema 不一致 → 整体降级）；②`select.rs try_arrow_passthrough` 守卫：仅裸全表 select（无 filters/order_by/distinct/pagination/fields/事务）+ 无 TTL + entity 全列白名单内 + 行数 ≤ max_limit + 无改写型 on_result 钩子 + 产物过 A' 出口门；③**P0-b `mutates_result` 能力标记**：`PksHook` trait 新增默认 **true**（fail-closed：未声明即改写型→直通退避），`HookRegistry::any_result_mutator` 聚合判定；QueryAuditHook 显式声明 false（只读不拖直通）；④类型等价契约钉死：老路径 Date/Timestamp/Decimal 经 JSON 物化为 Utf8，直通只承载四类原生列防类型漂移 | `select_arrow_passthrough_tests` 5 测绿（等价+列序/守卫回退×2/白名单/mutates_result fail-closed） |
| **simd-json 选型基准** | `pks-mcp simd_json_bench_tests`（--ignored 手动跑）：五档（~512B/4KB/64KB/1MB/8MB）×两解析器，30 迭代取中位。**debug profile 实测：simd-json 全程无优势**（512B 1.00x / 4KB 0.50x / 64KB 0.67x / 1MB 0.78x / 8MB 0.78x——小输入慢一倍，大输入也慢 22%）。**release 复核待内存窗口**（free 7.7GB 低于 release 编译 8GB 余量门）——若 release 仍无优势即自我否决成立，DSQP 入口保持 serde_json | 基准脚本落地，数据记录在案 |
| **§5.2 SchemaCache** | 实现点修正：真税在 storage 层 `get_field_names/get_field_types` **每次调用全量克隆字段名字符串**（每 insert ≥2 次）——缓存做在 BitcaskBackend（比原计划的 executor 层更靠数据面，29 个调用点全受益）：`schema_cache: RwLock<HashMap<String, Arc<CachedSchema>>>`，首查构建 Arc 复用；**失效 = DDL 全量清空**（create_table/drop_table/inject_entity_graph 三点 `invalidate_schema_cache`，三轮修订口径） | `schema_cache_tests` 3 测绿（Arc 指针等价命中/DDL 失效换 schema/ghost 表空语义） |
| **§5.3 小结果下限** | `MIN_ARROW_ROWS=32`：行数低于阈值 arrow 出口回退 JSON（与 A' 同回退语义）。初值保守结构阈值（IPC schema+帧头+base64 膨胀在小结果占比量级），**P0 直通 release 基准后按实测交叉点校准**（dispatch_post 注释已钉） | 编译绿；阈值校准挂 release 基准 |

### 二轮实施回归状态

- pks-bitcask insert 域：**175 测全绿**（schema_cache 29 调用点热路径切换后）
- pks-executor：P0 直通 5 测 + P1 直灌 3 测 + A' 门 2 测全绿；insert 全域回归在独立 target 运行中（届时补记）
- 已知非因果失败（一轮实施已甄别）：`bulk_insert_data_arrow_requires_feature` 只能在 default 编译跑；B8/txn 读己写两测为同事 WIP 的 auth 全局态并行竞态（单线程绿）

### release 实测性能数字（2026-09-19，独立 target 目录，中位数口径）

| 项 | 结果 | 口径 |
|----|------|------|
| **P0 列式直通** | **3.7x**（2.5ms vs 9.4ms） | 9,999 行×4 列裸 select + arrow 出口，30 轮中位，缓存每轮清空。归因：scan_columns 1.2ms + 组装 0.2ms，外层仅 0.1ms。**基准陷阱实录**：①首轮 5µs 假基准=精确值结果缓存回放（dispatch.rs get_result），已每轮 clear_results；②3 万行时守卫 `total > max_limit(默认1万)` 降级→"守卫白跑+老路径"叠加 45ms，一度误读为直通更慢 |
| **P1 入口直灌** | **≥16x**（16ms → <1ms） | 1 万行/批自动提交，10 轮中位；行数守恒校验通过（防"快=少写"）。省的是逐行 get+单行 WAL 放大开销 |
| **§5.2 SchemaCache** | **8.4x**（238µs → 28µs/万次） | 10 列 schema 查询，30 组中位。单次 2.4µs → 28ns；每 insert 请求省 ~4.7µs（names+types 两次） |
| **simd-json 复核** | **否决成立** | release 五档：4KB 慢 2.2x、64KB 慢 1.5x、8MB 慢 12%——全程无优势，DSQP 入口维持 serde_json，§四 正式关闭 |
| **A' 字节门 / mutates_result / MIN_ARROW_ROWS=32** | 结构性 | 防护性改动无正收益预期；MIN_ARROW_ROWS 初值 32 待宽表小结果交叉点数据校准 |

### 待办（数据依赖，不阻塞交付）

1. **release 基准两件**（等内存窗口 ≥ 峰值+8GB）：simd-json release 复核（定 §四 自我否决与否）；P0 直通 vs 老路径宽表延迟（校准 MIN_ARROW_ROWS）
2. plan40 文档回写：`mutates_result` 能力标记已按 §十二 承诺交付，需回写 plan40 的 on_result 描述（"可改写"→分型标记）

### 测试 feature 组合备注：`bulk_insert_data_arrow_requires_feature` 钉死"default 编译不含 payload_formats"断言，**只能在 default（无 feature）下运行**——带 `--features payload_formats` 跑会假红（与改动无关，已验证 default 下绿）

### 测试竞态修复（2026-09-19 二轮收编——用户裁定"移交没人接等于没做"，直接修）

`insert_cross_group_owner_conflict_denied` / `txn_pk_point_select_read_your_writes_and_snapshot`（plan41.1 cov 测试）在 `--test-threads=2` 下时序性失败。**真因修正**（首轮归因 task-local 有误——tokio task_local 无 runtime 时兜底是 std thread_local，线程级隔离不互踩）：真凶是 **`RLS_MODE` 进程级 AtomicU8**（`pks-auth/owner_stamp.rs:100`）+ `identity_group` once_cell 全局注册表——文件内另一测试的 Drop 复位（`set_rls_mode(Off)`）恰落在 B8 判定中途，RLS 臂短路 → 误报普通 DuplicateKey。修复：涉全局态的两测加 `#[serial]`（serial_test 3.5.0，pks-bitcask 既有先例模式），**B8 域 3 轮多线程连跑全绿 + insert 全域回归 69/70 绿**（唯一余失败为下方 feature 组合假红）。

## 十四、投机列拼装压测任务（plan52 P3 转正后执行）

> 2026-09-19：投机列拼装已以存储层旁路形态实现（`SpeculativeColumns`，喂-拼-取-弃），脱离 plan52 P3 观察区。本节记录后续压测验证任务。

### 任务 A：feature flag 开关实现

- **目标**：加 `speculative_columns` feature 门控，默认开启
- **位置**：`crates/pks-storage/Cargo.toml` 新增 `speculative-columns` feature；`speculative_columns.rs` 加 `#[cfg(feature = "speculative-columns")]`
- **验证**：关闭 feature 后 rotate 行为与改动前逐字节一致（回归测试）

### 任务 B：端到端收益 benchmark

- **目标**：测出"rotate 命中（跳过 V2/V3 解码+rebuild）"vs"rotate 未命中（原路径）"的延迟差
- **方案**：
  - 场景 1（命中）：写入 N 行 → 等待拼列完成 → 强制 rotate → 记录延迟
  - 场景 2（未命中）：写入 N 行 → 中间穿插 update/delete 打散 key 集合 → 强制 rotate → 记录延迟
- **预期收益**：命中路径应显著快于未命中（省掉 scan_raw_fmt_bitcask + V2/V3 解码 + rebuild_block 开销）
- **基座**：复用 `professional_bench.rs:2135` 的 rotate_hot_to_cold 调用模式

### 验收标准

| 指标 | 标准 |
|------|------|
| feature 开关 | 关闭后 rotate 行为与 baseline 一致 |
| 命中收益 | rotate 命中延迟 ≤ 未命中延迟 × 50%（即省一半以上） |
| 正确性 | 两种场景下数据完整性校验（checksum/行数）一致 |
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-executor/src/arrow_util/arrow_decode.rs:3`
  - `crates/pks-executor/src/select_insert_cov_tests.rs:3`
  - `crates/pks-datafusion/src/router/ctas_ndjson_null_tests.rs:4`
- **登记册 note**：1-5✅(二进制化消除往返);项6字段名缓存DSQP缺失
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

