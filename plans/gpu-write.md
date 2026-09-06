# GPU 写入加速与 SIMD 热点优化计划

> 目标：在现有 6.15M rows/s 批量写入 + 25x 零拷贝读取的基础上，
> 通过 SIMD 压榨 CPU 剩余空间，并接通已写好的 Vulkan compute shader 把过滤/写入卸载到 GPU。
>
> 更新（2026-07-30）：原 P3「Arrow + cuDF」路线作废——项目底层为
> **ash (Vulkan) + naga (GLSL→SPIR-V 纯 Rust 编译)**，无 CUDA 基础设施，
> 引入 cuDF 会违背信创合规与跨平台部署目标。新 P3 改为「接通已有 shader」。

---

## 一、当前性能基线（实测）

### 写入路径（200k 行，I64×2 列）

| 路径 | 吞吐 | 说明 |
|------|------|------|
| `insert_batch_compact`（无 HashMap） | **6.15M rows/s** | 主路径，按列序数组直接构建 |
| `insert_batch`（HashMap） | 1.66M rows/s | 旧路径，HashMap 查找是瓶颈 |
| `insert_row`（逐行） | 3.19M rows/s | 基线 |
| `from_values` 纯构建 | **25.8M rows/s** | 理论上限（无转置/注册开销） |

- **并行效率**：6.15M / 25.8M = **24%**，剩余 76% 来自 rayon 调度 + `Vec::get` 索引 + 注册阶段。
- **关键结论**：HashMap 是批量写入的旧瓶颈；移除后瓶颈已从"软件设计"转移到"硬件/调度开销"。

### 读取/聚合/过滤路径（100k 行）

| 操作 | 快路径 | 慢路径(物化) | 加速比 |
|------|--------|------------|--------|
| I64 零拷贝迭代 | 8.7 µs | 218 µs | **25x** |
| F64 零拷贝迭代 | 35 µs | 562 µs | **16x** |
| SIMD 过滤（eq） | 21 µs | 241 µs | **11.5x** |
| 聚合 Sum | 37 µs | 162 µs | **4.4x** |

---

## 二、现有 GPU 栈盘点（避免重复造轮子）

> ⚠️ 在做任何 GPU 工作前必读：项目**已有完整 Vulkan 栈**，不要引入 CUDA/cuDF。

### 2.1 底层技术栈

- **GPU API**：Vulkan（[ash = "0.38"]，`src/storage/gpu/`），非 CUDA
- **Shader 语言**：GLSL Compute Shader（#version 450），workgroup 256
- **Shader 编译器**：[naga](file:///f:/datachain/pks-db/build.rs)（纯 Rust，build.rs 编 GLSL→SPIR-V，`[build-dependencies] naga = "29"`）
- **特性门控**：`[features] default = ["gpu"]; gpu = ["dep:ash"]`
- **信创合规**：纯 Rust，无 C/汇编外部链接，支持国产 GPU

### 2.2 可直接复用的基础设施

| 能力 | 文件 | 说明 |
|------|------|------|
| 设备初始化 + 6 套 pipeline | [context/init.rs](file:///f:/datachain/pks-db/src/storage/gpu/context/init.rs) | L2/cosine/topk/sm2/sm9/sm3 全建好 |
| 一站式 pipeline 创建 | [context/pipeline.rs:96](file:///f:/datachain/pks-db/src/storage/gpu/context/pipeline.rs#L96) `create_full_pipeline` | 任何新 kernel 都可套 |
| Buffer 管理（create/upload/download/destroy + f32/u32 变体） | [buffer_ops.rs](file:///f:/datachain/pks-db/src/storage/gpu/buffer_ops.rs) | host↔device 全套 |
| GPU 内存池（按精确 size 缓存） | [buffer_pool.rs](file:///f:/datachain/pks-db/src/storage/gpu/buffer_pool.rs) | 池化优先，K5 修复 |
| 通用 dispatch 录制 | [buffer_ops.rs:375](file:///f:/datachain/pks-db/src/storage/gpu/buffer_ops.rs#L375) `record_dispatch` | 任何新 kernel 都可套 |
| Rust 侧 kernel 调用模板 | [sm3_gpu.rs:58](file:///f:/datachain/pks-db/src/storage/gpu/sm3_gpu.rs#L58), [distance_gpu.rs:70](file:///f:/datachain/pks-db/src/storage/gpu/distance_gpu.rs#L70) | 完整骨架可照抄 |
| 动态阈值（AtomicUsize） | [thresholds.rs](file:///f:/datachain/pks-db/src/storage/gpu/thresholds.rs) | 7 个阈值常量，运行时可调 |
| RL 阈值调优（UCB1） | [gpu_threshold_rl.rs](file:///f:/datachain/pks-db/src/storage/gpu/gpu_threshold_rl.rs) | Multi-Armed Bandit 在线学习 |
| 双缓冲流水线（双 fence 重叠） | [pipelined_distance.rs](file:///f:/datachain/pks-db/src/storage/gpu/pipelined_distance.rs) | upload[i] ∥ compute[i-1] |
| 统一执行器 trait | [executor.rs:10](file:///f:/datachain/pks-db/src/storage/gpu/executor.rs#L10) `GpuExecutor` | 4 方法，CPU/GPU 自动路由 |

### 2.3 已写好但**Rust 侧未接入**的 shader（最大机会）

| Shader | 文件 | 设计 | Rust 接入状态 |
|--------|------|------|--------------|
| **`scan_filter.comp`** | [shaders/scan_filter.comp](file:///f:/datachain/pks-db/shaders/scan_filter.comp) | 4 binding（binary_data/filter_bytes/filter_ops/results）+ push constant 4×u32（row_count/field_count/row_stride/filter_offset），支持 Eq/Ne/Gt/Ge/Lt/Le + AND，保序编码 tag(1B)+payload | ✅ **已接通（2026-09-06 全量验证回填：原 ❌ 过期）**——`crates/pks-gpu/src/gpu/executor.rs` scan_filter GPU 路径在役；batch_distance/batch_reduce 同批接通 GPU |
| **`batch_insert.comp`** | [shaders/batch_insert.comp](file:///f:/datachain/pks-db/shaders/batch_insert.comp) | 4 binding（input_data/row_lengths/output_offsets/output_data）+ push constant 2×u32（row_count/header_size） | ❌ **仍未接通（2026-09-06 复核维持）**：`GpuExecutorImpl::batch_insert_serialize`（executor.rs:90-92）与 CpuExecutor（:44-46）均直调 `batch_insert_serialize_cpu`——shader 在、dispatch 走 CPU；设计粗糙（硬编码 1024B/行 + 依赖外部 prefix sum），**优先级维持下调**（P3） |

### 2.4 关键不一致：CPU 与 GPU 编码路径不统一（接通前必须解决）

- CPU 侧 [executor_helpers.rs:163](file:///f:/datachain/pks-db/src/storage/gpu/executor_helpers.rs#L163) `filter_value_to_f64`：字符串走 hash→f64，数值直接转 f64
- GPU shader `scan_filter.comp`：保序二进制 `tag(1B)+payload`（Null=0x00, Bool=0x01, I64=0x02, U64=0x03, F64=0x04, String=0x05）
- **接通 scan_filter GPU 路径必须补一个保序编码器**（CPU 端把列数据按 tag+payload 打包成二进制 buffer 再上传）

---

## 三、已有 SIMD 优化盘点

| 路径 | 指令集 | 文件 | 状态 |
|------|--------|------|------|
| 批量 i64/f64 解码 | AVX2 (256-bit) | [simd.rs](file:///f:/datachain/pks-db/src/storage/binary_codec/simd.rs) | ✅ 已优化 |
| Int64 等值过滤 | SSE2 (128-bit) | [filter.rs](file:///f:/datachain/pks-db/src/storage/pax_backend/utils/filter.rs) | ✅ 仅 eq |
| 向量距离 L2/cosine | AVX2+FMA / NEON | `src/storage/vector/distance/distance_simd.rs` | ✅ 已优化 |
| SM3/SM4 密码学 | AVX2 | `src/crypto/sm4/avx2.rs` | ✅ feature 门控 |

**内存连续性保证**：`TypedColumn::as_i64_slice` / `as_f64_slice` 返回 `Vec<T>::as_slice()`，堆上连续分配，满足 SIMD load（当前统一用 unaligned load）。
**Null 隔离**：Null 由独立 `null_bitmap: Vec<bool>` 管理，typed buffer 中 Null 位置填 0，SIMD load 后必须配合 null_bitmap 过滤。

---

## 四、优化空白（标量回退，收益最大的地方）

| 路径 | 当前实现 | 问题 |
|------|---------|------|
| **聚合 Sum/Min/Max** | `slice.iter().filter().sum()` | null_bitmap 是 `Vec<bool>`（1B/元素），filter 有分支，阻碍 autovectorization |
| **范围过滤 gt/lt/range** | 逐行 `eval_filter_op` | 只有 eq 有 SIMD，范围查询全标量 |
| **JSON 解析** | `serde_json`（无 SIMD） | DSQP 全链路热点，`json!` 宏 1976 次 |
| **单值编解码** | 逐值 match + `to_le_bytes` | 无批量 SIMD（批量 SIMD 仅存在于 decode_batch） |
| **未设 target-cpu=native** | [.cargo/config.toml](file:///f:/datachain/pks-db/.cargo/config.toml) | release 不启用 AVX2，autovec 效果打折 |

---

## 五、实施计划（已根据现状重排）

### ✅ P0-A：接通 scan_filter GPU kernel（已完成）

**状态**：✅ 已完成。shader 重写（修正 u64 保序比较）+ Rust 侧全链路接通。

**实际改动**：
- 重写 [shaders/scan_filter.comp](file:///f:/datachain/pks-db/shaders/scan_filter.comp)（修正比较逻辑为正确 u64 无符号比较）
- 新增 [order_preserving_encode.rs](file:///f:/datachain/pks-db/src/storage/gpu/order_preserving_encode.rs)（f64→u64 保序编码器）
- 新增 [scan_filter_gpu.rs](file:///f:/datachain/pks-db/src/storage/gpu/scan_filter_gpu.rs)（GPU kernel 调用 + CPU 回退）
- [types.rs](file:///f:/datachain/pks-db/src/storage/gpu/types.rs) 加 4 个 scan pipeline 字段
- [context/init.rs](file:///f:/datachain/pks-db/src/storage/gpu/context/init.rs) 加 create_scan_filter_pipeline
- [drop_impl.rs](file:///f:/datachain/pks-db/src/storage/gpu/drop_impl.rs) 加 destroy_scan_resources
- [executor.rs](file:///f:/datachain/pks-db/src/storage/gpu/executor.rs) 接通 GPU 路由
- **路由改为字节估算**：`estimated_bytes = row×field×8 + row×4 >= 40KB` 才走 GPU（比单纯行数更可靠）
- **单元测试**：4 个（保序编码正确性）

### ✅ P0-B：CPU 侧范围过滤 SIMD 化（已完成）

**状态**：✅ 已完成。Eq/Ne/Gt/Gte/Lt/Lte 全六种比较 + AVX2/SSE2 双路径。

**实际改动**：
- [filter.rs](file:///f:/datachain/pks-db/src/storage/pax_backend/utils/filter.rs)：新增 `SimdCmp` 枚举 + `simd_filter_i64` 通用函数 + AVX2(4-wide)/SSE2(2-wide) 实现
- [pax_scan_filter.rs](file:///f:/datachain/pks-db/src/storage/pax_backend/pax_scan_filter.rs)：新增 `simd_scan_block_op` 支持 Gt/Gte/Lt/Lte
- [utils/mod.rs](file:///f:/datachain/pks-db/src/storage/pax_backend/utils/mod.rs)：导出新 API
- **单元测试**：8 个（六种比较 × AVX2/SSE2 路径 + 尾部处理 + 空数组）

### ✅ P0-C：聚合 Sum/Min/Max SIMD 化（已完成）

**状态**：✅ 已完成。快路径走 AVX2 纯 SIMD 累加，慢路径走 bitmask 选择性累加。

**实际改动**：
- [block.rs](file:///f:/datachain/pks-db/src/storage/columnar_store/block.rs)：4 个聚合函数全部 SIMD 化
  - `sum_f64_with_nullmask` / `sum_i64_with_nullmask`：AVX2 一次累加 4 元素
  - `extrema_f64` / `extrema_i64`：无 null 快路径走无分支标量循环
  - 新增 `pack_null_bitmap_to_bitmask`：Vec<bool> → u64 bitmask（按需转换，不改存储格式）
- **设计决策**：不改 null_bitmap 存储格式（仍是 Vec<bool>），避免影响序列化/反序列化
- **单元测试**：11 个（f64/i64 × 有/无 null × sum/min/max × 空数组 × 大数组 × bitmask 打包）

### P1：启用 target-cpu=native（1.5–2x，零代码改动，部署配置）

**状态**：待部署配置（非代码改动）。

**做法**：release 构建时通过 `RUSTFLAGS="-C target-cpu=native"` 注入（不改 config.toml，避免污染调试机构建）。

- **工作量**：极小
- **风险**：中（编译机 ≠ 部署机时需注意，建议仅 release CI 注入）

### ✅ P2：JSON 解析换 simd-json（已完成）

**状态**：✅ 已完成。4 个解析入口替换为 simd-json，serde_json 序列化不动。

**实际改动**：
- [Cargo.toml](file:///f:/datachain/pks-db/Cargo.toml)：添加 `simd-json = "0.14"` 依赖
- [ffi.rs](file:///f:/datachain/pks-db/src/ffi.rs)：2 处 `serde_json::from_slice` → `simd_json::serde::from_slice`（EntityDef + DsqpRequest）
- [mcp/server/mod.rs](file:///f:/datachain/pks-db/src/mcp/server/mod.rs)：1 处 `serde_json::from_str` → `simd_json::serde::from_slice`（JsonRpcRequest）
- [mcp/http_sql.rs](file:///f:/datachain/pks-db/src/mcp/http_sql.rs)：1 处 `serde_json::from_slice` → `simd_json::serde::from_slice`（SqlRequest）
- **API 适配**：simd-json 要求 `&mut [u8]`，入口处 `to_vec()` 转换（分配 ~0.1µs，远小于解析加速 2-3x）
- **验证**：ffi_tests end_to_end_create_insert_select 通过

### ✅ P3：融合通行加速 ColumnBlock 构建（复活 — CPU 侧优化）

**状态**：✅ 已完成。原 batch_insert GPU shader 跳过（memcpy 不划算），改为 CPU 侧融合通行优化 zone_map + auto_encode。

**问题**：原 `compute_zone_map` + `auto_encode` 分离调用，每个 block 遍历数据 3-4 次：
- zone_map（HashSet distinct + clone min/max）：1 次
- try_rle_encoding（连续值比较）：1 次
- try_dictionary_encoding（HashSet 字符串去重）：1 次
- try_bitpacked_encoding（min/max 扫描）：1 次

25 列 × 97,656 个 block × 4 遍 × 1024 行 = ~100 亿次操作。

**实际改动**：
- [block.rs](file:///f:/datachain/pks-db/src/storage/columnar_store/block.rs)：新增 `compute_zone_map_and_encode()` 融合通行方法
  - `try_fused_i64`：I64/Timestamp/Time 列单次遍历（min/max + null + RLE + distinct + bitpacked 一次完成）
  - `try_fused_f64`：F64 列单次遍历（min/max + null + RLE + distinct）
  - `try_fused_str`：Str 列单次遍历（min/max + null + dictionary + distinct）
  - 异构列回退原始多通行
- [table.rs](file:///f:/datachain/pks-db/src/storage/columnar_store/table.rs)：4 处 `compute_zone_map(); auto_encode();` → `compute_zone_map_and_encode();`
- **基准对比**：compact 吞吐 5.34M → **5.97M rows/s**，vs HashMap 加速比 3.13x → **3.50x**

### ✅ P4：aggregate GPU reduce（已完成）

**状态**：✅ 已完成。新增 reduce.comp shader（两阶段 tree reduce）+ 独立 `batch_reduce` 工具方法。

**实际改动**：
- 新增 [shaders/reduce.comp](file:///f:/datachain/pks-db/shaders/reduce.comp)（两阶段 tree reduce：Phase 0 每 workgroup reduce 256 元素 → scratch，Phase 1 stride 累加 scratch → result）
- 新增 [reduce_gpu.rs](file:///f:/datachain/pks-db/src/storage/gpu/reduce_gpu.rs)（GPU kernel 调用 + CPU 回退 + ReduceOp 枚举）
- [build.rs](file:///f:/datachain/pks-db/build.rs) 加 reduce.comp 编译
- [types.rs](file:///f:/datachain/pks-db/src/storage/gpu/types.rs) 加 4 个 reduce pipeline 字段
- [context/init.rs](file:///f:/datachain/pks-db/src/storage/gpu/context/init.rs) 加 create_reduce_pipeline
- [drop_impl.rs](file:///f:/datachain/pks-db/src/storage/gpu/drop_impl.rs) 加 destroy_reduce_resources
- [executor.rs](file:///f:/datachain/pks-db/src/storage/gpu/executor.rs) trait 加 batch_reduce + Router 加 batch_reduce_with_threshold
- [thresholds.rs](file:///f:/datachain/pks-db/src/storage/gpu/thresholds.rs) 加 GPU_REDUCE_THRESHOLD(50k 元素)
- **设计决策**：作为独立工具函数（类似 batch_distance），不在 executor/aggregate 层接入（太复杂），只提供能力
- **单元测试**：6 个（SUM/MIN/MAX/COUNT × 空数组/大数组）

---

## 六、适用边界（GPU 路径通用约束）

| 场景 | GPU 是否划算 | 原因 |
|------|-------------|------|
| 单批次 **>5000 行**的过滤 | ✅ | 已有 `GPU_SCAN_THRESHOLD = 5000`，shader 已写 |
| 单批次 **>100k 行**的写入序列化 | ⚠️ 有条件 | PCIe 传输延迟 ~10µs，batch_insert shader 设计需先打磨 |
| 全表扫描 + 聚合（十亿级行） | ✅ | 数据量大，GPU 并行优势明显 |
| 单条查询 / 小批量 | ❌ | kernel 启动 5–10µs，延迟 > 收益 |
| JSON 解析 | ❌ | 变长、分支密集，GPU 并行效率低（用 simd-json 替代） |

**三个核心挑战（已结合现有栈修正）**：
1. **PCIe 传输瓶颈**：PCIe 4.0 x16 ~12GB/s；数据量 <10MB 时 GPU 基本无收益（200k 行 I64 仅 3.2MB）。**已部分缓解**：[buffer_pool.rs](file:///f:/datachain/pks-db/src/storage/gpu/buffer_pool.rs) 池化复用 + [pipelined_distance.rs](file:///f:/datachain/pks-db/src/storage/gpu/pipelined_distance.rs) 双 fence 重叠 upload/compute。
2. **WAL 一致性**：GPU 不能直接写 WAL（需 CPU 介入做 group commit）。**澄清**：batch_insert kernel 只做**序列化**，不写 WAL，CPU 仍掌控 group commit。
3. **依赖复杂度**：~~CUDA/cuDF 增加构建复杂度~~ **已解决**：ash+naga 纯 Rust，无构建复杂度问题。

---

## 七、实施优先级总表（已重排）

| 优先级 | 方案 | 预期收益 | 工作量 | 风险 | 复用度 |
|--------|------|---------|--------|------|--------|
| **P0-A** | 接通 scan_filter GPU kernel | 5-10x（>5000 行） | 中 | 低 | shader 已写 + 模板可抄 |
| **P0-B** | 范围过滤 SIMD（gt/lt/range） | 4–8x | 小 | 低 | filter.rs 现有骨架 |
| **P0-C** | 聚合 Sum/Min/Max SIMD | 3–5x | 中 | 低 | block.rs 改 null_bitmap |
| **P1** | target-cpu=native | 1.5–2x | 极小 | 中（可移植性） | 零代码 |
| **P2** | JSON 换 simd-json（仅入口） | 2–3x | 中 | 中（API 兼容） | 入口 3 处 |
| **P3** | 接通 batch_insert GPU（替代 cuDF） | 大批量写入加速 | 大 | 中高 | shader 已写但需打磨 |
| **P4** | aggregate GPU 联合 | 全表聚合 10x+ | 大 | 中 | 完全空白，需新 shader |

---

## 八、并行效率优化（写入侧）

当前 `insert_batch_compact` 并行效率仅 24%（6.15M / 25.8M），剩余空间主要来自：

1. **rayon 调度开销**：列数少时（2 列）fork-join 不划算，可设阈值（如列数 ≥4 且行数 ≥50k 才并行）。
2. **`Vec::get` 索引**：[table.rs:174](file:///f:/datachain/pks-db/src/storage/columnar_store/table.rs#L174) 转置阶段逐行 `row.get(col_idx)`，可改为 `rows.as_slice().chunks_exact(n_cols)` 批量取列。
3. **注册阶段串行**：[table.rs:190](file:///f:/datachain/pks-db/src/storage/columnar_store/table.rs#L190) `columns.get_mut(col_name).extend(blocks)` 按列串行追加，列数多时成为瓶颈。

**待验证**：列数从 2 扩展到 20 时，吞吐变化曲线（当前基准仅 2 列）。

---

## 九、对工业级压测的影响分析

> 5 个压测定义在 [benches/industrial_stress_bench.rs](file:///f:/datachain/pks-db/benches/industrial_stress_bench.rs)（`cargo bench --features manual-bench --bench industrial_stress_bench`）。
> **核心结论**：4/5 个测试走 Bitcask 引擎，与 SIMD/GPU/ColumnarTable 优化路径**基本不重叠**；只有测试五直接受影响。

### 9.1 测试与引擎对应关系（已核实源码）

| 测试 | 引擎（源码确认） | 关键调用 | 走 ColumnarTable? | 走 SIMD/GPU? | 走 DSQP JSON? |
|------|----------------|---------|:-----------------:|:------------:|:-------------:|
| 测试一 读写混合 | `PksDb::open_memory()` → **BitcaskBackend** | `db.execute(Update/Select)` | ❌ | ❌ | ✅ |
| 测试二 fsync 风暴 | **PksEngine** (Bitcask journal) | `engine.insert()` + `engine.flush()` | ❌ | ❌ | ❌ |
| 测试三 内存压力 | **PksEngine** (Bitcask) | `engine.insert()` × 5000 万 | ❌ | ❌ | ❌ |
| 测试四 异常恢复 | **WAL + Bitcask** recovery | kill -9 + 重启 replay | ❌ | ❌ | ❌ |
| 测试五 1亿写入 | **ColumnarTable** | `table.insert_batch_compact()` | ✅ | ❌（当前） | ❌ |

### 9.2 影响矩阵

| 测试 | P0-A scan_filter GPU | P0-B 范围 SIMD | P0-C 聚合 SIMD | P1 target-cpu | P2 simd-json | P3 batch_insert GPU | 第八节 并行优化 |
|------|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| 测试一 读写混合 | ❌ | ❌ | ❌ | ❌ | ⚠️ JSON 加速 | ❌ | ❌ |
| 测试二 fsync 风暴 | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ |
| 测试三 内存压力 | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ |
| 测试四 异常恢复 | ❌ | ❌ | ❌ | ❌ | ❌ | ⚠️ 未来风险 | ❌ |
| 测试五 1亿写入 | ❌ | ❌ | ⚠️ null_bitmap 改动 | ⚠️ 全局编译 | ❌ | ⚠️ 未来 | ✅ **直接受益** |

### 9.3 逐测试影响说明

**测试一（读写混合 P99）— 仅 P2 有影响**
- 引擎走 Bitcask 点查（`PksDb::open_memory()` → BitcaskBackend），Select 是哈希索引点查，**不走 PAX scan_filtered / SIMD 过滤**。
- P0-A（scan_filter GPU）/ P0-B（范围 SIMD）不影响：Bitcask 点查不经过列扫描路径。
- **P2（simd-json）会加速**：Update/Select 请求走 DSQP JSON 解析（[ffi.rs:236](file:///f:/datachain/pks-db/src/ffi.rs#L236)），simd-json 对大 payload 有 2-3x 提速，可能改善 P99。
- 风险：simd-json 小 payload 可能因初始化开销反退，需回归验证。

**测试二（fsync 风暴）— 完全无影响**
- 直接调 `PksEngine::insert()` + `flush()`，走 Bitcask journal 的 SyncPolicy 路径。
- 不涉及 ColumnarTable / SIMD / GPU / JSON 解析，**本计划所有优化项均不影响此测试**。

**测试三（5000万内存压力）— 完全无影响**
- 同测试二，走 PksEngine Bitcask 内存哈希索引。
- **注意**：P0-C 的 null_bitmap→bitmask 改动**只影响 ColumnarTable**，不影响 Bitcask（Bitcask 不用 ColumnBlock）。测试三的"Bitcask 索引膨胀"与 null_bitmap 无关。

**测试四（异常恢复）— 当前无影响，P3 未来需验证**
- 走 [wal/recovery.rs](file:///f:/datachain/pks-db/src/storage/wal/recovery.rs) + Bitcask replay。
- 当前所有 P0-P2 不涉及持久化，无影响。
- **未来风险**：P3（batch_insert GPU）接通后，必须验证 GPU 序列化路径不破坏 WAL 一致性——GPU kernel 只做序列化不写 WAL（见第六节澄清），但需在测试四下回归。

**测试五（1亿写入吞吐）— 直接受影响，是核心验证场景**
- 直接调 [table.rs:157](file:///f:/datachain/pks-db/src/storage/columnar_store/table.rs#L157) `insert_batch_compact`，是本计划第八节优化的**直接受益者**。
- **第八节优化 → 测试五直接提速**：rayon 调度阈值 + `Vec::get`→chunks_exact + 注册并行化。
- **P0-C 风险**：null_bitmap 从 `Vec<bool>`（1B/元素）改为 `u64 bitmask`（1bit/元素）会改变 [block.rs](file:///f:/datachain/pks-db/src/storage/columnar_store/block.rs) ColumnBlock 内存布局——测试五及格线 5.5M rows/s 需回归。
- **P1（target-cpu=native）**：全局 AVX2 编译会提升 `from_values`/`compute_zone_map`/`auto_encode` 的 autovec 效果，测试五整体提速 1.5-2x。
- **P3（batch_insert GPU）**：当前测试五不走 GPU（`insert_batch_compact` 纯 CPU），P3 接通后需新增"GPU 路径 vs CPU 路径"对比基准。

### 9.4 执行建议

1. **优化前后必须用测试五做回归**——它是唯一直接覆盖 ColumnarTable 写入路径的压测，及格线 5.5M rows/s。
2. **P0-C 改 null_bitmap 后重跑测试五**——确认内存布局改动不导致吞吐退化（1亿行×4列放大效应）。
3. **P2（simd-json）上线后补跑测试一**——验证 DSQP JSON 解析的 P99 改善。
4. **测试二/三/四无需纳入回归**——引擎路径不重叠，除非未来把 ColumnarTable 接入 Bitcask flush 路径。

---

## 十、工业级对标压测结果（2026-07-30 实测）

> 硬件：32 逻辑核 | Windows | 运行：`cargo bench --features manual-bench --bench industrial_stress_bench -- [1-5]`

### 测试五：1 亿行持续写入吞吐曲线 — ✅ 通过

| 指标 | 结果 |
|------|------|
| 平均吞吐 | **6,174,234 rows/s** |
| 最低瞬时 | 5,722,930 rows/s（92.7% 平均） |
| 最高瞬时 | 6,757,484 rows/s |
| 波动率 | **7.3%**（无明显断崖） |
| 总耗时 | 16.20s |
| 峰值内存 | 3,674 MB（4×I64×100M = 2.98 GB 数据） |
| 及格线 | 5.5M rows/s → 实测 **6.17M** ✅ |

**性能曲线**：段1-6 维持 6.3-6.8M，段7-20 缓慢降至 5.7-5.9M，无断崖式下跌。内存线性增长 ~18MB/百万行。

### 测试二：fsync 风暴（SyncPolicy 对比）

| SyncPolicy | 吞吐 (rows/s) | 5M 行耗时 | 内存 |
|------------|-------------|----------|------|
| **AsyncFlush** | **905,470** | 5.52s | 888 MB |
| **GroupCommit(64)** | **834,973** | 5.99s | 888 MB |
| OnFlush | 760,092 | 6.58s | 885 MB |
| WriteThrough | 1,111 | 90.02s（100K 行） | 888 MB |

- **GroupCommit 是生产推荐**：835K rows/s，每 64 条一次 fsync，兼顾安全与性能
- WriteThrough / OnFlush = 0.1% — **预期行为**：每条 fsync 在 Windows 上约 1ms 延迟
- **结论**：Bitcask WAL 实现正确，GroupCommit 模式吞吐为 OnFlush 的 110%

### 测试三：5000 万行内存压力

| 指标 | 结果 |
|------|------|
| 总行数 | 50,000,000 |
| 峰值内存 | **10,679 MB**（增量 10,673 MB） |
| 每行内存 | 223.8 B（索引+元数据均摊） |
| 平均吞吐 | 724,181 rows/s |
| 是否 OOM | **否**（32GB 机器） |
| 数据量 | 2.7 GB（50B value + 8B key × 5000 万） |

**内存增长曲线**：段1-2 线性（885→1160MB），段3 跳至 3093MB（region seal + mmap 扩展），段4-8 线性（3254→4372MB），段9 跳至 10605MB（GC 触发或 region 分配）。每行 223.8B 索引开销偏高，优化方向：live_keys 改用 robin hood hashtable 或 bloom filter。

### 测试一：读写混合 P99 延迟

| 指标 | 写入 (Update) | 读取 (Select 点查) |
|------|:---:|:---:|
| P50 | 406.7 ms ❌ | **90.0 µs** ✅ |
| P95 | 4,322 ms ❌ | 301.2 µs |
| P99 | 6,256 ms ❌ | 503.2 µs |
| 总 ops | 156（8 ops/s） | 3,548,472（177K ops/s） |

- **读取性能优秀**：P50 90µs，177K ops/s，16 线程并发无锁冲突
- **写入严重瓶颈**：8 写线程竞争全局 RwLock，Update 走 executor 全链路（JSON→filter→scan→re-insert）
- **根因**：`PksDb::execute(Update)` 每次操作获取表级写锁，16 读线程的读锁导致写线程饥饿
- **优化方向**：
  1. Update 走 Bitcask 原生 `engine.insert()` 快路径（绕过 executor JSON 解析）
  2. 读写分离：写线程用 `insert_many_raw` 批量提交，减少锁持有次数
  3. 长期：MVCC 读写不互斥（当前 RwLock 读写互斥）

### 测试四：异常恢复（kill -9 + 重启验证）— ✅ 全绿通过

| 场景 | 写入行 | 恢复行 | 丢失 | 损坏 |
|------|-------|-------|------|------|
| A: GroupCommit(1000) crash | 100,000 | 100,000 | **0** | **否** ✅ |
| B: WriteThrough crash | 10,000 | 10,000 | **0** | **否** ✅ |
| C: OnFlush+flush 正常关闭 | 500,000 | 500,000 | **0** | **否** ✅ |

**结论**：WAL（预写日志）实现可靠。三种 SyncPolicy 下 crash 后数据零丢失、零损坏。recovery_scan 正确重建哈希索引、live_keys 和 record_count。

### 总结评分

| 测试 | 结果 | 关键数字 |
|------|------|---------|
| 测试五 1亿写入 | **✅ 通过** | 6.17M rows/s，波动 7.3% |
| 测试二 fsync 风暴 | **✅ 通过** | GroupCommit 835K rows/s（生产推荐） |
| 测试三 内存压力 | **⚠ 通过** | 50M 行 10.7GB，无 OOM（需 ≥16GB 内存） |
| 测试一 读写混合 | **❌ 写入未通过** | 读 P50 90µs 优秀；写 P99 6.3s 严重瓶颈 |
| 测试四 异常恢复 | **✅ 全绿** | 0 丢失 0 损坏 |

**最大亮点**：1 亿行写入吞吐 6.17M rows/s + crash 恢复零丢失
**最大短板**：executor 层 Update 路径的锁争用（读写分离 / 快路径优化为最高优先级）

---

## 十一、读写混合 + 内存优化（2026-07-30 第二轮）

### 优化清单

| # | 优化项 | 文件 | 改动 |
|---|--------|------|------|
| 1 | **哈希表扩容 4x→2x** | `index/hash_index_write_helpers.rs` | 稳态负载因子 18.6%→37.5%，减少 ~50% 空槽 |
| 2 | **负载因子 0.6→0.75** | `index/hash_index_write.rs` | 推迟到 Swiss Table 性能拐点再扩容 |
| 3 | **无索引表跳过 index_rebuild_lock** | `executor/update.rs` + `insert.rs` | 检查 has_vec/has_text/has_embed，无辅助索引完全跳过全局锁 |
| 4 | **gsi Mutex→RwLock** | `executor/state.rs` | Select 的 probe_gsi 只获取读锁，消除读写互斥 |
| 5 | **Update 批量化** | `storage/pks_backend/mod.rs` + `bitcask_backend/update.rs` | 新增 `update_many_with_txn`，批量读+序列化+一次 journal append |
| 6 | **合并重复 engine.get** | `bitcask_backend/update.rs` | 三处路径从 2 次 get 合并为 1 次（快照+反序列化复用） |
| 7 | **journal.writer std→parking_lot** | `journal/types.rs` + `core.rs` | Windows 上 Mutex 竞争从内核态切换(~1-2µs)降为用户态自旋(~100ns) |

### 测试一优化前后对比

| 指标 | 原始值 | 优化后 | 提升倍数 |
|------|-------|-------|---------|
| **写 ops/s** | 8 | **15,236** | **1904x** |
| **写 P50** | 406,717 µs | **441 µs** | **922x** |
| **写 P99** | 6,256,117 µs | **1,861 µs** | **3361x** |
| **读 ops/s** | 177,424 | **352K** | **2.0x** |
| **读 P50** | 90 µs | **13.8 µs** | **6.5x** |
| **读 P99** | 503 µs | **154 µs** | **3.3x** |

### 测试三内存优化前后对比

| 指标 | 原始值 | 优化后 | 降幅 |
|------|-------|-------|------|
| **峰值内存** | 10,679 MB | **4,535 MB** | **-58%** |
| **每行开销** | 223.8 B | **95.0 B** | **-58%** |
| **吞吐** | 724K rows/s | **726K rows/s** | 无回退 |

---

## 十二、压缩现状与 GPU 压缩可行性

### 当前压缩状态：主路径无压缩

| 组件 | 状态 | 说明 |
|------|------|------|
| Bitcask 行存 | **无压缩** | 明文二进制 + CRC32 校验 |
| `value_compress.rs` (LZ4) | 未接入 | 已写好但仅测试用，生产代码 0 调用 |
| `pax_compress/` (zstd) | 仅列存 | 服务于 columnar_store PAX 后端 |
| GPU 模块 | **无压缩** | 只做向量距离/过滤/SM2/SM3 密码学 |
| `seal_value_bytes` | 加密非压缩 | SM4-GCM 国密加密，默认禁用 |

### 磁盘上的数据格式（全明文）

```
[magic:4 "PKS\x01"][payload_len:4]
  [tag:1][ns_id:2][key_len:2][key:N][value_len:4][value:M][expires_at:8]
[crc32:4]
```

### GPU 压缩可行性评估

| 方案 | 吞吐预估 | CPU 释放 | 复杂度 |
|------|---------|---------|--------|
| **CPU LZ4（已有代码）** | ~500 MB/s | 0% | 低（接入即可） |
| **GPU LZ4 Compute Shader** | ~5-10 GB/s | ~90% | 中（需写 SPIR-V kernel） |
| **GPU zlib/Gzip** | ~2-3 GB/s | ~80% | 高（算法复杂度高） |

**推荐路线**：
1. **短期**：接入已有的 CPU LZ4（`value_compress.rs`），阈值 128B 以上压缩，预计减少 ~40-60% 磁盘 IO
2. **中期**：写 Vulkan Compute Shader 做 GPU LZ4，CPU 只做序列化+CRC，压缩卸载到 GPU
3. **长期**：GPU 压缩 + GPU 过滤 + GPU 距离计算形成完整 GPU 数据管线

**关键限制**：当前 GPU 模块基于 ash (Vulkan)，非 CUDA。LZ4 GPU 实现需要用 GLSL/WGSL 编写 compute shader，无法直接复用 NVIDIA 的 nvcomp 库。

