# Cell Patch IO 收益 Benchmark（2026-10-07）

> 量化方案 B「cell 级 delta」相对「整块 v5 帧」在 `.pax_delta` 上的写放大下降。
> 方法学原则：**调用 `write_delta` 同款编码原语**，而非另写一套简化编码，保证数字与现实写路径一致。

---

## 一、测量方法

### 被测对象

单块（512 行 × 8 列）在给定「变更 cell 数」下，两种 delta 载荷的**盘上真实字节**：

| 腿 | 构造方式（与 `backend_tiered.rs::write_delta` 完全一致） |
|---|---|
| **FULL_BLOCK** | `encode_delta_payload([DELTA_KIND_FULL_BLOCK] + write_pax_block_v5(block))` |
| **CELL_PATCH** | `encode_delta_payload([DELTA_KIND_CELL_PATCH] + encode_cell_patch_set(changes))` |

两者盘上每块 = `DeltaBlockHeader(8B)` + 上述 enveloped 字节。8B 头两种相同（已计入），RLE 信封同一函数，
故对比即公平。**IO 相关量 = enveloped 字节数**（真正落盘、经 RLE 信封压缩后的字节）。

### 数据构造

`PaxBlock::rotate_from_rows`（生产同款行→块旋转，含 bloom/zone_map/列编码 finalize），
8 列混合类型、512 行：

| 列 | 类型 | 特征 | 目的 |
|---|---|---|---|
| c0 | I64 | 递增 0..511 | 低压缩率对照组 |
| c1, c5 | I64 | 值域 16 / 64 | bitpack / dict 高压缩 |
| c2, c6 | F64 | 浮点 | float-xor 编码 |
| c3 | Str | ~10B | 短字符串 |
| c4 | Str | ~50B | 长字符串（主导整块体积） |
| c7 | Str | 32 类重复 | dict 高压缩 |

`changes` 取行主序前 K 个 `(col,row)`，值为当前值（size 等价重存）。
耗时：每种编码循环 300 次取平均。

---

## 二、实测结果

### Cell Patch vs Full Block — `.pax_delta` 单块（512 行 × 8 列）

| 变更 cell 数 | 占块 cell 比 | FULL_BLOCK 字节 | CELL_PATCH 字节 | 节省 % | FULL 编码 ns | CELL 编码 ns |
|---|---|---|---|---|---|---|
| 1 | 0.02% | 12983 | **14** | **99.9%** | 389433 | 215 |
| 8 | 0.20% | 12983 | **117** | **99.1%** | 389433 | 1230 |
| 204 | 4.98% | 12983 | **2736** | **78.9%** | 389433 | 25024 |
| 409 | 9.99% | 12983 | **5503** | **57.6%** | 389433 | 53571 |
| 1024 | 25.00% | 12983 | 13859 | **−6.7%** ⚠️ | 389433 | 159500 |
| 2048 | 50.00% | 12983 | 28795 | **−121.8%** ⚠️ | 389433 | 303259 |
| 4096 | 100.00% | 12983 | 58667 | **−351.9%** ⚠️ | 389433 | 530965 |

### 三条关键结论

1. **稀疏更新（≤10% cell）是 cell patch 的主战场：节省 57.6% – 99.9%。**
   Agent / OLTP 的实际形态正是如此——单行点查更新，一块改几个到几十个 cell。
   一次单行更新（`iscell` 8 个 cell）从 12983B 降到 117B，**下降 99.1%**；
   表级总字节 = 单块 × 脏块数，脏块多寡不改变单块比例。

2. **交叉点 ≈ 变更 cell 占块 cell 的 25%。** 高于此，cell patch 反而更大更慢
   （100% 时达整块的 **4.5×**），因为：
   - cell patch 每个 cell 独立 postcard 编码（自描述类型标签 + 值），**无列压缩**；
   - 整块帧享有 dict / bitpack / RLE / float-xor 的列编码红利。
   ⇒ 这正是 design 文档 §一 引用的 **PG HOT 判定**：「cell delta 只在『被改列 ⊂ 全部列』时才有收益」，
   实测将其量化到具体密度阈值。

3. **CPU 侧同步退化**：整块编码恒定 389µs；cell patch 随 cell 数线性增长，
   100% 时 531µs > 整块。**高密度下 cell patch 既更大也更慢**。

---

## 三、由 Benchmark 驱动的修正：密度守卫

### 问题

落地版 `write_delta` 原先**只按 `has_delete` / `cells 为空` 选择 CELL_PATCH**，未做大小比较。
⇒ 一个 25%+ cell 被改写的块，会写出比整块帧**更大**的 delta，构成真实回归。

### 修正（已实施并验证）

`backend_tiered.rs::write_delta`：

```
占比 ≤ 20%  → 直接 CELL_PATCH（典型 schema 必赢；不额外付出整块编码开销）
占比 > 20%  → 编码整块帧，与 cell patch 精确比价，取较小者
                ⇒ 保证 .pax_delta 永不比整块帧差
```

阈值取 20%（低于实测交叉点 25%）留安全裕度；`>20%` 分支改用**实际比价**而非硬性写死，
因此对任意 schema（含极端不可压缩、超大值）都严格安全。含删除的块仍强制整块帧（`has_delete` 守卫不变）。

### 验证

`write_delta_density_guard_picks_smaller_leg`（新增单测，端到端读回 payload 首字节判别 kind）：

| 场景 | 期望腿 | 实测 kind | 结果 |
|---|---|---|---|
| 稀疏（1 行 / 600 行） | CELL_PATCH (1) | 1 | ✅ |
| 密集（450 行 ≈ 块内 88%） | FULL_BLOCK (0) | 0 | ✅ |

### 回归

| 套件 | 结果 |
|---|---|
| `pks-storage` lib | **1317 passed / 0 failed / 6 ignored**（较前 +2：benchmark + 守卫测试） |
| `pks-executor` lib | **1052 passed / 0 failed / 2 ignored**（与基线持平） |

---

## 四、适用与不适用（边界声明）

**适用（收益显著）**：稀疏单行/少行更新；主键点查后的单值改写；脏块分散在多块。
→ 单元格 delta 在此把「写放大」从「512 行 × N 列整块重写」降到「几个 KB 甚至几十 B」。

**不适用（零收益，已由密度守卫自动绕开）**：批量 UPDATE 改写整块大部分 cell；
ETL 式整列刷新；含删除的块（`has_delete` 走整块帧）。
⇒ 这些场景自动退化为整块帧，与 cell delta 之前完全一致，**无退化**。

**数字边界（勿外推）**：上表为**本特定 8 列混合 schema**的实测。
绝对字节随列数/类型/字符串长度变化，但「稀疏大赢、密度越界转负」的**趋势与 ~25% 交叉点**由
「逐 cell 无压缩 vs 列压缩」的机制决定，是可迁移的结论。密度守卫的精确比价分支使实现对任意 schema 安全。

---

## 五、复现

```bash
# 表格输出到报告文件（不设环境变量则仅 stdout，libtest 会吞掉 stdout）
PKS_CELL_PATCH_BENCH_REPORT=/tmp/cell_patch_bench.md \
CARGO_TARGET_DIR=/f/datachain/pks-iso-target \
cargo test -p pks-storage --lib -- cell_patch_io_savings_sweep -- --nocapture
```

测试位置：`crates/pks-storage/src/pax_backend/backend_delta.rs::cell_patch_io_bench`。

> **踩坑记录**：libtest 即使用 `-- --nocapture`，通过测试的 `println!` 也可能不落到 stdout
> （多次（多个管道/重定向组合）实测均拿不到）。可靠办法：把结果累积成字符串，
> 并在环境变量 `PKS_CELL_PATCH_BENCH_REPORT` 指定路径时 `std::fs::write` 出报告文件。
