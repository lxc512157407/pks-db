# PKS 存储格式最终规格（plan46）

> 版本：v1.15（2026-09-25 BATCH-46 勘误——嵌套帧引擎侧实态修正，非格式演进；此前 v1.12 冻结 + v1.13/v1.14 两轮封卷勘误，版本行 v1.11 为漏更，2026-09-22 对账修正）  
> 状态：**v1.12 格式冻结——§7.9 代码级从零解析器演练通过（crates/pks-format 29 测试全绿，13 项发现全处置，见附录 G v1.12）；batch-1 解除阻塞**  
> **BATCH-49a 盘点（2026-09-25，BATCH-46 勘误）**：嵌套帧 enc 13/14 的参考读侧已实现（`crates/pks-format/src/pax.rs` `decode_nested`——LIST offsets/varint/validity/递归子帧 + STRUCT + MAX_NESTED_DEPTH，spec_drill.rs 含字节级构造测试）。~~"引擎侧 `pax_io_v5.rs` 对 enc 13/14 零消费（grep 实证）"~~ **该实证是假阴性，勘误如下**：该文件含 UTF-8 中文注释被 grep 判为二进制，无 `-a` 时静默返回空——"两段 grep 全 0 = 字面量消失假象"陷阱实录（AGENTS 跨仓库经验条目）。实态：**引擎侧读写臂早已落地**——commit `d5ff0c68`（2026-09-20 11:19，batch-4b）：写臂 LIST offsets base+varint 差分 / STRUCT 字段名节（`build_v5_frame` 的 `ENC_V5_LIST`/`ENC_V5_STRUCT` 分支）+ `nested_depth()` >32 整体拒绝 + 读臂完整重建（`read_column_block_v5_from_slice` 两臂：offsets 回读/null 行空数组/子帧 data_count 校验；STRUCT 字段名唯一校验/子帧恒等校验）+ `nested_frame_tests`（roundtrip 三态/二层嵌套/深度 32 边界/§7.7 注入共 6 测）。**"待 pax_io_v5 WIP 窗口"的阻塞不存在**，嵌套帧 enc 13/14 工程闭环；§8.1 batch-4 其余项（稀疏主键旁车/region CRC/附录 E 类型-编码矩阵）不在本勘误范围、另行核验。pks-format 参考读侧与引擎读臂并存，双读侧对拍属后续增量。
> 目标：一步集大成，零包袱快速超车，开源即冻结  

---

## 目录

1. [设计哲学：零包袱快速超车](#1-设计哲学零包袱快速超车)
2. [架构分层决策](#2-架构分层决策)
3. [上帝视角评审与对标](#3-上帝视角评审与对标)
4. [最终格式规格](#4-最终格式规格)
5. [性能评估方案](#5-性能评估方案)
6. [百家出处对照](#6-百家出处对照)
7. [整理注意点清单](#7-整理注意点清单)
8. [实施路线](#8-实施路线)

---

## 1. 设计哲学：零包袱快速超车

### 1.1 核心定位

- **plan46 = 最终格式规格，一步集大成**——站在 DuckDB/Parquet/ClickHouse/Iceberg/Lance 等巨人肩膀上，吸取多年精华，叠加我们验证过的帧族架构。
- **没有 v6**：v5 是唯一在役格式。"v5.0/5.1/5.2"是实施批次号，不是格式版本号。**"v6"仅作为未来格式版本的占位符**出现在个别挂点说明中（如 reserved 字段、云原生 manifest 化触发条件）——当前不存在、不计划、不承诺。
- **零包袱演进政策**：
  - 磁盘任何时刻只有一种格式版本
  - 演进 = 全量重写（迁移工具常备，开源前可破坏性演进）
  - **开源时点 = 格式冻结起点**，之后进入兼容承诺 / deprecation 政策

### 1.2 为什么我们可以超车

| 系统 | 包袱 | 我们的优势 |
|---|---|---|
| Parquet | 十年兼容铁律锁死演进，THP 大行组讨论多年不敢落地 | 零用户，磁盘只有一种版本 |
| DuckDB | 五次 bump storage version (64→69)，每次带迁移器 | 单版本在役，全量重写无心理负担 |
| ClickHouse | MergeTree 历史包袱，wide/compact 两种 part 格式并存 | 一次设计到位，无历史债务 |
| Iceberg | manifest 层级多，写放大 | seq 戳嵌入式简化，文件级自包含 |

**我们的核心资产**：v4 帧族架构验证过的 enc_tag 零版本挂载能力——这是全行业少有的正确投资，Parquet 的 enc 空间有同款弹性但十年没敢用。

### 1.3 演进路线图

```
v1 (06-09) ──▶ v2 (~08中) ──▶ v3 (08-26) ──▶ v4 (08-28) ──▶ v5 (本设计)
   │             │              │              │              │
   │             │              │              │        ┌──────┴──────┐
   │             │              │              │        │ batch-1 v5.0  │
   │             │              │              │        │ batch-2 v5.1  │
   │             │              │              │        │ batch-3 v5.2  │
   │             │              │              │        └───────────┘
   │             │              │              │
   │             │              │         格式冻结（开源时点）
   │             │              │
   │             │         校验体系补课①
   │             │    （CRC32 块级校验，commit 8d592223）
   │             │
   │        v2 解压税事故
   │    （plan33 门 #4 归因，commit 5f8a3234）
   │
  零校验
```

---

## 2. 架构分层决策

### 2.1 流水线总览（v1.2 对齐 architecture.md §3.1 二进制边界原则）

```
                    主序列化边界（唯一出入）
外部数据 ──JSON/DSQP/SQL──▶ ┌──────────────────────────────┐ ──JSON/DSQP/SQL──▶ 外部消费
             └─Arrow旁路─▶  │   中间层：全二进制双态         │ ──Arrow旁路─┐
             (data_arrow,   │  CompactValue（DSQP 行式）    │ (response_
              feature默认关) │  ColumnarChunk（列式直通）    │  format=arrow)
                             └──────────┬───────────────────┘
                                        │ 零转换（1:1 同构）
                                        ▼
                             磁盘：PAX v5 自研二进制
```

- **主序列化边界**：`DsqpRequest`/`DsqpResponse` 是唯一出入（JSON/DSQP/SQL 三入口归一）——与 architecture.md §3.1 一致
- **Arrow 旁路**：入口 `data_arrow`（base64 IPC）/ 出口 `response_format=arrow`，feature `payload_formats` **默认关**（v1.6）——是旁路不是主通道
- **中间层双态**：DSQP 行式路径用 CompactValue；列式路径用 ColumnarChunk（plan51 P0 直通已接线：scan_columns → ChunkColumn::Shared → RecordBatch，实测 3.7x）；两条内部表示全程二进制，互转是二进制域内格式变换（architecture.md「二进制编解码边界」）
- **存储**：PAX v5 自研二进制，与列式中间表示同构，零转换开销

### 2.2 存储层选型对比

| 候选 | 中间→存储转换 | 压缩能力 | 演进灵活性 | 结论 |
|---|---|---|---|---|
| **PAX v5 自研** | **零转换**（ColumnBlock↔列帧 1:1 同构，v4 已验证） | 列级自适应编码全保留 | enc_tag 零版本挂载 | ✅ 推荐 |
| Arrow IPC 存盘 | 每次落盘/读回双重转换 | 裸列式不压缩，套 zstd 失去列级自适应 | 锁死 Arrow spec | ❌ 否决 |
| Parquet 存盘 | 双重转换（ColumnBlock→Arrow→Parquet） | 通用但保守 | Parquet spec 锁死，十年铁律 | ❌ 否决 |

### 2.3 决策依据

- **为什么自研 PAX v5**：
  1. 中间层与存储层同构（零转换开销）——这是 DuckDB 被验证过的架构
  2. 列级自适应编码全保留（FORBP / 字典帧 / FLOAT_XOR / FSST）——比 Arrow/Parquet 通用压缩更优
  3. enc_tag 零版本演进能力——Parquet 十年铁律锁死的灵活性
  4. 五形态统一（嵌入式 / 传统 C/S / 分布式 / 云原生 / AI 原生）——Parquet 不适合嵌入式

- **生态互操作如何解决**：
  - 职责由 Arrow 进出口承担（Arrow IPC / Parquet 导入导出）
  - Parquet 导出桥降级为锦上添花的工具（COPY TO parquet）
  - **修正评分矩阵**：v5 在"生态互操作"维度得分仍为 1 分（存储格式本身评分），但架构层面通过 Arrow 进出口已解决

### 2.4 进出口税实测现状（v1.2 引用 plan51 实测，替代拍脑袋目标）

进出口税不是待测项——**plan51（2026-09-19 二轮实施）已实测并落地**：

| 项 | plan51 实测（release，中位数） | 口径 |
|---|---|---|
| 出口列式直通（P0） | **3.7x**（2.5ms vs 9.4ms） | 9,999 行×4 列裸 select + arrow 出口，30 轮中位 |
| 入口直灌列写（P1） | **≥16x**（16ms → <1ms） | 1 万行/批自动提交，行数守恒校验通过 |
| SchemaCache（§5.2） | **8.4x**（238µs → 28µs/万次） | 10 列 schema 查询，单次 2.4µs → 28ns |
| simd-json 复核 | **否决成立**（release 全档无优势） | DSQP 入口维持 serde_json |

> v5 相关的进出口税复测点：batch-1 落地后用 dsqp_e2e_bench 同基座复测 P0/P1（存储层换了格式，直通/直灌的数字会变），沿用 plan51 双口径纪律（存储微基准 vs 端到端分开标注）。

---

## 3. 上帝视角评审与对标

### 3.1 评分矩阵（12 维度 × 10 分制）

| 系统 | 完整性 | 压缩率 | 扫描吞吐 | 点查/剪枝 | 写入吞吐 | 删除/更新 | 元数据效率 | 演进/兼容 | 生态互操作 | AI 原生 | 嵌入式 | 云/对象存储 | **总分(120)** |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| v1 (06-09) | 1 | 1 | 3 | 2 | 5 | 2 | 5 | 3 | 0 | 0 | 7 | 2 | **31** |
| v2 (~08中) | 1 | 6 | 4 | 2 | 6 | 2 | 5 | 4 | 0 | 0 | 7 | 3 | **40** |
| v3 (08-26) | 6 | 6 | 5 | 3 | 6 | 2 | 6 | 7 | 0 | 0 | 7 | 3 | **51** |
| v4 (08-28) | 6 | 8 | 8 | 6 | 7 | 3 | 5 | 9 | 0 | 0 | 8 | 3 | **63** |
| **v5 设计** | **9** | **9** | **9** | **8** | **7** | **7** | **8** | **9** | **1** | **7** | **9** | **5** | **88** |
| DuckDB | 9 | 10 | 9 | 8 | 8 | 6 | 9 | 8 | 8 | 4 | 10 | 6 | **95** |
| Parquet | 8 | 8 | 8 | 9 | 6 | 4 | 9 | 10 | 10 | 6 | 7 | 9 | **94** |
| ClickHouse | 8 | 9 | 10 | 9 | 10 | 7 | 7 | 7 | 7 | 7 | 4 | 6 | **91** |
| Iceberg v3 | 9 | 7 | 8 | 8 | 6 | 10 | 9 | 10 | 9 | 5 | 3 | 10 | **94** |
| Lance v2 | 7 | 8 | 8 | 7 | 8 | 8 | 8 | 7 | 6 | 10 | 9 | 8 | **94** |

> **评分说明**：
> - v5 为**设计分**（每项含实现漂移风险），其余为**生产实测分**
> - "生态互操作"评分指存储格式本身的能力，架构层面通过 Arrow 进出口已解决（见 2.2 节）
> - 评分口径：10 分 = 该维度业界最佳，1 分 = 严重缺陷或缺失
> - **总分为 12 维逐格加总**（v1.1 修正：v1.0 版 v1/v2/v3/v4/v5/DuckDB/CH/Iceberg 总分均有算术错误，已重算——v4 实际 63 分，比 v1.0 显示的更强，对标结论不翻转；v1.11：嵌套帧 enc 13/14 入 spec，完整性 8→9、总分 87→88，口径仍为设计分）

### 3.2 评分依据

| 维度 | 依据 |
|---|---|
| 完整性 | v1/v2 无校验（位翻转静默错值），v3 块 CRC，v5 头+idx CRC；v1.11 嵌套帧 enc 13/14 入 spec（§4.3.4/§4.3.5），类型完整性缺口闭合（设计分，实现排 batch-4） |
| 压缩率 | v1 裸，v2 LZ4/ZSTD，v4 去 tag+FORBP+字典，v5 + FLOAT_XOR+FSST+u16 字典 |
| 扫描吞吐 | v1 逐值 tag，v4 O(1) 跳帧 + 8 块 rayon，v5 大行组 |
| 点查/剪枝 | v4 idx key 剪枝（无 bloom 落盘），v5 bloom 持久化 |
| 写入吞吐 | v4 自适应编码，v5 行组变大 delta 粒度粗化（通过配置缓解） |
| 删除/更新 | deleted 字节 → 块帧位图（唯一源）+ 内存层删除集 + WAL delta_keys（三层合并，见 §4.4.1；v1.9 修正——v1.0 旧设计"稀疏 DV"残留至评分依据表，v1.1 已砍 idx DV 节，依据表述与正文矛盾） |
| 元数据效率 | v4 1024 行 idx 条目多，v5 分级行组自适应 |
| 演进/兼容 | v4 帧族已验证二次挂载（enc 8/9），v5 继承；冻结后 enc 挂载政策成文化（§4.7，v1.11 新增） |
| 生态互操作 | 存储格式本身 1 分，架构层面 Arrow 进出口已解决 |
| AI 原生 | v5 向量帧 enc12 |
| 嵌入式 | v5 分级行组（嵌入式默认 8192 行） |
| 云/对象存储 | v5 seq 戳预留，对象存储友好顺序读 |

### 3.3 优点（5 条，已验证为正确的投资）

1. **帧族增量挂载是全行业少有的正确投资**：enc_tag 空间设计让 enc 8/9/10/11/12 扩展零版本号变更落地。十个对标系统里只有 Parquet 的 enc 空间有同款弹性。
2. **v4 超集策略消灭迁移税**：v2→v4 时代"盘格式混布毁基准口径"事故（plan33 归因）不会再现。
3. **出处对照纪律**：每条设计可溯源，不是发明的轮子都标了原产地。
4. **分级行组真正"兼得"**：表级 block_rows/block_bytes 双阈值，读侧按文件头字段解释，嵌入式 8192 与分析 122880 共存，v4 老文件零迁移。
5. **五形态统一是差异化定位**：DuckDB 做嵌入式但非第一优先级，CH 完全放弃嵌入式。

### 3.4 缺点/风险（8 条，需通过设计消除）

| 风险 | 严重性 | 评分影响 | 消除措施 |
|---|---|---|---|
| 生态孤岛 | **战略级** | 存储格式本身仍为 1 分 | 架构层通过 Arrow 进出口解决，导出桥锦上添花 |
| idx 与 .pax 双文件非原子对 | 高 | -1 分 | seq 戳对（.pax/.idx 各写 seq，open 不配对响亮报错） |
| CRC 块级粒度 | 中 | - | 明示：损坏定位粗 vs 实现简单，可接受权衡 |
| FSST 自研风险 | 中 | - | 改为引入 `fsst` crate（Apache-2.0），不自研 ~500 行 |
| 行组变大 → delta 粒度粗化 | 中 | - | 配置指引：写频繁表 1024~2048 行，分析表 122880 行 |
| f8 量化召回率 | 低 | - | per-column 精度配置 + 召回率基线文档 |
| 无 snapshot/时间旅行 | 低 | - | 明确：云原生形态需要时走 manifest 化（v6 触发条件），v5 只留 seq 挂点 |
| 设计分 vs 实测分 | 低 | - | 评分矩阵标注口径：v5 为设计分，每项含实现漂移风险 |
| 嵌套递归解析复杂度 | 中 | - | 深度上限 32（写侧超限响亮报错，读侧计数超限响亮报错）；frame_len 逐级可跳过，不理解嵌套语义的消费者可整帧跳过（v1.11 随 enc 13/14 引入） |
| 嵌套帧无 zone_map | 低 | - | 嵌套帧恒 has_stats=0，不参与剪枝（ offsets 本身无统计语义）；叶字段级统计/剪枝是 batch-4+ 可能增量，非承诺（v1.11） |
| 嵌套 enc 与 13-15 保留位冲突 | 低 | - | enc 13=LIST / 14=STRUCT 已占用（原 13-15 保留），15 仍保留；冻结后新增 enc 走 §4.7 政策（v1.11） |

### 3.5 差距分析与超车路径

- **当前**：v5 设计 88/120（v1.11 嵌套入 spec：完整性 8→9；v1.1 曾重算修正 v1.0 总分算术错误）
- **目标**：DuckDB 95（差 7 分），Parquet/Lance/Iceberg 94（差 6 分）
- **差距根因与修复**：
  1. **生态互操作 -9 → 架构层面解决**：Arrow 进出口承担互操作职责，存储格式本身得分保持 1 分但总分已不受影响
  2. **idx 原子性 -1**：seq 戳对可修复
  3. **AI 原生落地 -3**：f8 召回率文档 + 实测可修复
  4. **嵌套缺口已闭合（v1.11）**：enc 13/14 偏移模型入 spec（§4.3.4/§4.3.5），实现排 batch-4（§8.1）

### 3.5.1 分层预期与超车路径（能否超过 97）

**可以超过。93-95 是"现有 spec 兑现"的保守预期，不是天花板。**

| 档位 | 分数 | 条件 |
|---|---|---|
| 设计分（当前） | 88 | 全部实现漂移风险未兑付（v1.11 嵌套入 spec；v1.1 重算基数） |
| spec 兑现 | 92-94 | batch-1~3 落地，bloom/vector/seq/桥全兑现 |
| **+ 四超车项** | **96-98** | 矩阵内反超 DuckDB 的 95 |
| 剔除互操作 11 维口径 | DuckDB 87/110 vs v5 87/110 → 含超车项 92~93/110 | 明细：DuckDB 95-8=87；v5 88-1=87（v1.11 同步嵌套加分）；超车项增益 = 完整性+1、点查+1~2、删更+2、元数据+1（v1.0 的"~96/110"无推导依据，已修正） |

**路径一：四个超车项（spec 外增量，建议 batch-3 后按实测数据排优先级）**

| 超车项 | 维度增益 | 出处/先例 | 成本 |
|---|---|---|---|
| region 级 CRC（列帧内各 region 独立校验） | 完整性 8→9 | Parquet 页级同粒度 | 中（帧头 +4B/region） |
| 稀疏主键索引旁车（每 N 块键样本 + 内存 ART） | 点查 8→9~10 | CH 稀疏主索引 | 中 |
| 异步 compaction（后台合并 DV/碎片块） | 删除/更新 7→9 | CH mutation/Iceberg compaction | 高 |
| idx 条目 delta 编码（offset 差分） | 元数据 8→9 | CH mrk2 同思想 | 低 |

**路径二：矩阵内直接赢强项**
- 压缩率：混合负载（POINT/RECT/IPv6/MAC/JSON 的 PHYS 12-24 专用定宽 + region zstd 双层）可超 DuckDB；纯浮点/纯字符串打平即赢（他们十年调优）
- 嵌入式：分级行组 + mmap + 无服务进程，可打平 DuckDB 的 10

**路径三：矩阵外独有（incumbents 结构性给不了）**
- 五形态统一：矩阵 12 维无此维度——DuckDB 无原生分布式、CH 放弃嵌入式、Iceberg 无嵌入式，我们唯一满分
- 零包袱演进速度：Parquet 大行组讨论五年不敢落地，我们 3 个月一轮全量重写；新硬件（CXL/存算分离）新负载（AI）出现时差距复利放大——静态矩阵测不出动态优势

**诚实声明（v1.1 扩充）**：v5 spec 本身**不是代际跃迁**——压缩 1.25~1.6x、扫描 1.6x 属增量优化，删除/向量是功能从无到有；v5 的定位是**终局基座**（统一版本 + 原子性 + 功能补全 + 挂点预留），量级跃迁靠 batch-4/5 超车项与零包袱演进速度。静态分超 95 ≠ 产品赢——DuckDB 的分里有十年生产稳定性与生态，我们的分里有实现漂移风险；矩阵衡量设计潜力，不是工程成熟度。真正的超车判据 = 演进速度 × 场景覆盖，不是矩阵总分。超车项用 batch-1~3 实测数据决定取舍（如 bloom 落地后点查实测已达标，稀疏主键可不做）。

### 3.6 历史锚点（已有实测数据）

以下为仓库中已有实测记录的性能锚点，用于验证设计合理性：

| 锚点 | 场景 | 实测数据 | 出处 |
|---|---|---|---|
| 字典帧回落证伪 | SF=10 TPC-H，distinct≤4 回落 V4_VAR | 总量 +16.4%（1931→2248ms），Q18 +34%/Q17 +29% | plan43 E3-2，benches/reports/tpch_compare_sf10_20260906.md |
| v2 解压税事故 | SF=0.5 TPC-H，地板失真根因 | 归因于 v2 盘格式解压开销，非冷缓存非 recluster | plan33 门 #4，commit 5f8a3234 |
| SF=300 物化 | SF=300 TPC-H，全量物化 | 1.8 亿行，87min，free 稳 28-30GB | commit 22bd43f4 aeris O(n³) 修复后 |
| SF=0.5 内存峰值 | SF=0.5 TPC-H 全 22 查询 | PeakWorkingSetSize 7.35GB | benches/reports/tpch_report.md:443 |
| 增量检查点双断点 | 脏块图未同步导致 .pax_delta 不生成 | 2026-09-18 修复 | pax_backend/mod.rs 大段注释 |
| v4 帧落地 | plan37 ④b | commit 40fd2901 |
| 字典帧落地 | plan43 E3 | commit 2eef7c5b |
| FORBP 落地 | plan38 S1 | 2026-08-29 |
| CRC32 引入 | 校验体系补课① | commit 8d592223，2026-08-26 |
| 块级 CRC 引入 | plan37 校验 | 8d592223（校验体系补课①） |

---

## 4. 最终格式规格

### 4.1 文件头（40 字节，v1.3 修正标题——v1.2 扩宽后遗留旧值）

| 偏移 | 长度 | 字段 | 说明 |
|---|---|---|---|
| 0 | 4 | magic | `b"PAX1"`（兼容 v1-v4） |
| 4 | 4 | version | `5`（v5 格式） |
| 8 | 4 | num_blocks | 块数 |
| 12 | 4 | num_columns | 列数 |
| 16 | 4 | block_rows | 行组行数（默认 8192） |
| 20 | 4 | block_bytes | 行组字节阈值（默认 8MB） |
| 24 | 4 | reserved | 保留（v6 再用；v1.5 修正——24-27 不是 seq，seq 在 28-35） |
| 28 | 4 | seq_low | **原子性 seq 低 32 位**（与 idx 对齐） |
| 32 | 4 | seq_high | **原子性 seq 高 32 位**（扩展到 u64，v6 启用） |
| 36 | 2 | flags | 保留（v1.4 清零：bit0"bloom 在 idx"删除——bloom 存在与否由 idx 统计节 mode 自描述，.pax 头不再越权描述 .idx 内容；bit1/bit2 前版已释放；15 位全保留） |
| 38 | 2 | reserved | 扩展用 |

- **.pax 头完整性（v1.7 走查锚点①发现——八轮评审未抓）**：.pax 头 40B 本身无 CRC（idx 头有 header_crc32 而主文件没有，不对称）。**裁决：接受**——兜底链 = 头字段错翻（如 version/num_blocks 翻转）会在后续解析中必然触发块级 CRC 失配或 idx 配对校验失败，响亮报错不静默；不为此加头部 CRC（40B 头的 CRC 覆盖收益 < 头部开销与写路径复杂度）。
- **version=5** 标识 v5 格式。读侧行为（v1.3 统一，与 4.6 对齐）：**version=4 仅 batch-1 过渡期支持（迁移完成即删）；version<4 响亮报错**（指向迁移工具）。v1.1 的"version<5 报错"与本条矛盾，作废
- **seq**：扩展到 u64（seq_low+seq_high），与 idx v3 的 u64 seq 对齐。v5 写 seq_low=seq，seq_high=0；**v5 seq 计数器逻辑上 u32，达到 2^32-1 时写入侧响亮报错强制全量重写重置（v1.5 写死——不做回绕不做自动 bump seq_high；零包袱政策下溢出前应已演进 v6，此为兜底）**。
- **头预读规则（v1.12 补——§7.9 代码级演练发现 F1）**：version 在偏移 4-7，分流前解析器只能保证 32B 可读——**预读长度不得写死 40B**（v4 文件只有 32B 头，写死 40B 会误拒合法 v4 文件）；正确顺序 = 读 32B → 按 version 分流 → version=5 再扩读至 40B。

### 4.1.1 块边界算法（v1.1 新增——消除双阈值歧义）

写侧切块判定（每个 flush 周期逐行累积时检查）：

1. **先到先切**：`rows >= block_rows` 或 `bytes >= block_bytes` 任一满足即切块（字节口径 = **压缩前**裸字节数，编码器决策需要原始数据）
2. **文件级统一**：block_rows/block_bytes 是**文件头字段**，同一文件内所有块用同一参数；不同文件可不同（表级配置在建表/物化时决定，tpch 物化 122880、嵌入式默认 8192）
3. **超宽行兜底**：单行裸字节 > block_bytes 时该行独占一块（不截断不分裂），块大小上限 = max(block_bytes, 单行裸字节)；**v1.8 写死校验不变量：块组装完成后 block_len 值（块尾 − 块首 − 4）必须 ≤ 0x7FFF_FFFF（idx bit31 复用 overlaps 后的表示上限），超限写入侧响亮报错——校验点在组装后而非单行裸字节前置估算（第九轮评审指出原">2GB 报错"未扣除块开销，方向正确；但其 21B 扣减只算了块级固定开销，漏列帧开销：公共头 11B × num_columns + zone_map ≤41B × num_columns，行数多的块超出更多，故改为组装后终检，语义覆盖一切块）**；空块（row_count=0）**不允许**——块帧必须至少含 1 行（delta compaction 产生的小块合并到相邻块，不产生空块）
4. **末块**：不足阈值即文件结束，正常小块收尾（读侧按 row_count 解释，不假设满块）

### 4.1.2 列名节（v1.3 补全——v1.0/v1.1 漏定义，冻结阻断项）

文件头之后、首个块帧之前，必须有列名→列序映射（否则读侧无法把列帧对回字段名；v1.1 的 §7.7"读侧不依赖外部 schema"只对 PHYS 类型成立，**列名仍需盘上元数据**）：

```
[列名节] [len: u32][name: utf8 bytes] × num_columns
```

- **列序契约**：第 i 个列名对应所有块帧中的第 i 个列帧；列序在建表时冻结，**与 schema 字段序一致**
- **PHYS 类型在列帧头自描述**（类型可随列演进而帧内自证），列名在文件级（列集合不随块变）
- **布局紧凑性（v1.7 走查锚点①发现——八轮评审未抓）**：文件头→列名节→块帧序列→块帧之间**全部字节紧凑、无对齐填充**（解析器逐字节推进，不做任何 align）
- 对齐 v4 现行格式（`pax_io.rs` Field Names 节同款），v5 迁移工具直接沿用写法

### 4.2 块帧（每块）

```
[CRC32:u4][block_len:u4][row_count:u4][keys × n × i64][deleted 位图][列帧 × num_columns]
```

- **CRC32**：块级校验；**覆盖范围 = block_len 字段起至块尾**（不含 CRC 自身 4B；与 v3/v4 口径一致）。**算法参数组（v1.12 钉死——§7.9 代码级演练发现 F10：原文只写"CRC32"未指定变体，不同实现可能算出不同 CRC 而互相拒收）**：IEEE 802.3 反射参数组 = 多项式 0xEDB88320（reflected）、初值 0xFFFFFFFF、终异或 0xFFFFFFFF、输入输出均反射（即 zlib/PNG 同款）；标准检验向量 `crc32("123456789") = 0xCBF43926`，实现须以该向量自检
- **block_len**：块总长度（自描述，便于跳过；**口径 = block_len 字段自身起至块尾**，即 `块尾 = 块首 + 4 + block_len`——v1.4 修正 v1.3 的 +8 算术错：block_len 字段在偏移 4，从字段首量到块尾只需 +4；idx 基表条目 block_len 同此口径）
- **row_count**：行数
- **keys**：**排序键（i64），数据必须按此键升序排列，不允许 null**。key_min = keys[0]、key_max = keys[n-1]（直接取首尾，不做公式推导——变长块下公式不成立）。**键来源规则（v1.3 补全）**：①表有单列 i64 主键 → 用主键值；②无 i64 主键（含复合键/字符串/UUID 键）→ 用**全局连续行号**填充，此时 key 区间退化为行号段——点查剪枝对行号无意义，**复合/字符串/UUID 主键的检索走 batch-4 稀疏主键索引旁车（键样本旁车），不进 .pax keys 字段**。**嵌套列（enc 13/14）禁止作为键来源（v1.11）**：嵌套值无全序，keys 字段遇到嵌套列声明为主键时建表侧响亮报错
- **排序保证（v1.3 补全——块内与块间两层）**：
  - **块内**：keys **非递减**（keys[i] ≤ keys[i+1]，写侧切块前排序保证；同键重复值允许——主键语义由上层唯一性约束承担，格式层不查重。v1.8 修正术语：v1.3 起"严格升序"与"同键重复值允许"同句矛盾——严格升序=不允许相等，按其实现二分查找会误判重复键块）
  - **块间**：**不要求全局有序，只承诺块间 key 区间不重叠**（区间重叠 = 剪枝失效）。实现路径：①批量物化（tpch 类）写侧全局排序后切块，天然既有序又不重叠；②增量追加（热区 rotate 产生的新块）key 区间与既有块**可能重叠**——处置 = 该块 idx 条目 `overlaps=true`（基表条目 block_len bit31，见 4.4），读侧剪枝遇 overlaps 块**不跳过**（保守放行，与 plan30"剪枝是提示不是承诺，多扫不算错"同语义）；重叠消除由 batch-4/5 异步 compaction 归并排序完成
  - **全局有序（可选强化）**：分布式按 shard key 分片 + 分片内排序时，块间天然有序，可整体二分——这是 OLTP 路径的推荐配置，非格式强制
- **deleted 位图**：⌈n/8⌉ 字节，bit=1 表示已删除；**删除信息唯一源**（idx 不再存储 DV）。**墓碑语义（v1.3 替换 v1.1 的自相矛盾哨兵）**：已删行的列数据**保留在列帧中**（位图与列帧行号一一对齐），直至 compaction 回收——全删块 = 正常 row_count + 位图全 1（读侧按位图跳过整块数据，无特殊哨兵；空间由 batch-4/5 异步 compaction 回收）
- **列帧**：见 4.3 节（列序 = 文件头 Field Names 节声明顺序，见 4.1.2）

### 4.3 列帧族（enc_tag 空间）

| enc_tag | 名称 | 帧布局 | 出处 |
|---|---|---|---|
| 6 | v4-fixed | `[公共头][width][validity?][data][zone_map]`（width = 值字节宽度 1/2/4/8/16，u8——与 phys 配合决定定宽布局；DEC128 特例：数据区前置 scale u8，布局权威在附录 C #9；v1.14 读侧消歧兼容存量无 scale 工件，见修订记录） | v4 遗产 |
| 7 | v4-var | `[公共头][offsets][validity?][bytes][zone_map]` | v4 遗产 |
| 8 | forbp | `[公共头][base][bit_width][DEC128 scale u8?][validity?][packed][zone_map]`（DEC128×forbp v1.13 随批勘误：数据区前置 scale u8 与 fixed 同规则——类型-编码矩阵对拍实证写侧已产读侧漏认致位流错位）；v1.14 读侧消歧兼容存量无 scale 工件——flen 字节账目唯一判定（两解释 zm 尺寸恰差 1、{1,41} 无相邻对），legacy 帧帧内 scale 落 0 由 schema 层回填，见修订记录） | plan38 S1 |
| 9 | dict | `[公共头][codebook][validity?][codes][zone_map]` | plan43 E3 |
| 10 | **FLOAT_XOR** | `[公共头][base][leading_width][validity?][xorpacked][zone_map]` | DuckDB Chimp |
| 11 | **FSST** | `[公共头][sym_count][symbols][ref_stream][zone_map]`（`symbols` = 重复 sym_count 次 `[sym_len: u8][sym_bytes]`；**无 validity——null 由 0xFF 哨兵表达，flags.bit0 恒 0**） | DuckDB/FSST 论文 |
| 12 | **VECTOR** | `[公共头][dim][scalar_type][quant(f8)?][validity?][payload][ivf?][zone_map]`（quant 仅 scalar_type=2 时存在） | Lance v2/USearch |
| 13 | **LIST** | `[公共头][list_offsets][validity?][子列帧×1][zone_map]` | Arrow offset 模型 |
| 14 | **STRUCT** | `[公共头][field_count][字段名节][validity?][子列帧×field_count][zone_map]` | Arrow/帧内自描述 |
| 15 | 保留 | - | 未来扩展 |

> 公共头 = 4.3.0a 的 11B 定长（enc_tag/data_count/frame_len/phys/flags），所有帧统一开头；`?` = 由公共头 flags 位控制存在与否，不在帧体重复声明（v1.4 统一——原表各帧展开头字段与公共头重复/顺序不一致）。
>
> **帧内段序总规则（v1.6 补全，含可选节）**：`公共头 → enc 特有定长字段 → validity（若 flags.bit0）→ 数据载荷 → 可选节（如 VECTOR ivf，若对应 flag 位）→ zone_map`——可选节位于数据之后、zone_map 之前；首尾锚点恒为公共头与 zone_map，中间各段存在性全由 flags 位表达。
>
> **validity 位置统一规则（v1.5 补全）**：所有帧的 validity（若存在）位于 **enc 特有字段之后、数据载荷之前**；上表 8/9/10/12 原 v1.4 漏标已补齐。
>
> **null 表示单源原则（v1.5 立规）**：null 只允许一种表示——多数帧用 validity 位图（flags.bit0），FSST 用 0xFF 哨兵（**flags.bit0 恒 0**，写侧置 1 视为格式错误）；VECTOR 的 ivf assignments 用 0xFFFF 哨兵（null 行不占桶，其 payload 位全 0）。禁止任何帧同时存在两种 null 表示。
>
> **forbp packed 位打包（v1.5 写死）**：`base`（phys 定宽 LE）+ `bit_width: u8`（每值有效位宽 0-64）+ `packed` 位流 = 每值取低 bit_width 位、LSB-first 连续排列、跨字节不补齐、总长 = n × bit_width 位向上取整到字节。
>
> **dict codes 宽度与 null（v1.5 写死，v1.12 修边界）**：`distinct ≤ 255 → u8`、`≤ 65535 → u16`、否则 u32（宽度由 distinct 决定，读侧先解 codebook 即知。**v1.12 修——§7.9 代码级演练发现 F6：原文 "≤256→u8 / ≤65536→u16" 是 off-by-one，码值最大 = distinct（真实符号 1~distinct），distinct=256 时码 256 装不进 u8**）；null 行占位码 = 0（codebook 的 0 号保留给 null，真实符号从 1 号编起）；validity 存在时 null 行码 = 0 且不参与 codebook 构建。

#### 4.3.0a 列帧公共头（v1.3 补全——v1.1 遗漏，冻结阻断项；所有列帧以此开头，帧布局表中的 `[...]` 即本头）

> **记法声明（v1.5 立规）**：帧布局图中 `字段:uN`（如 `CRC32:u4`、`enc_tag:u8`）是 **"N 字节宽"的紧凑记法**，字段真实类型以附录 A 速查表为准（u4 记法 = u32 类型）——消除 `u4` 被误读为 4 位的歧义。

```
[enc_tag: u8]        # 列帧编码标识（附录 B 空间；与 4.3 表第一列同值）
[data_count: u32]    # 本帧值数 = 块行数（含 null 占位；变长帧 = offset 数 - 1）
[frame_len: u32]     # 帧总长（含公共头自身，从 enc_tag 起至 zone_map 尾；读侧可整帧跳过）
[phys: u8]           # 物理类型（附录 C 空间；解析器按此解释后续字段宽度）
[flags: u8]          # bit0=有 validity（0=全非 null 省略位图）；bit1=有 ivf（VECTOR 专用）；bit2=有 region CRC 节（§4.3.6，v1.11 预留位定义，位于数据后 zone_map 前）；bit3-7 保留（0）
```

- 公共头固定 **11B**（1+4+4+1+1），后接各 enc 特有字段 → validity（若 flags.bit0）→ 数据 → zone_map
- **frame_len 使列帧可跳过**：与块帧 block_len 同理，解析器无需理解 enc 内部即可越过非目标列
- 4.3 表中 v4-fixed 帧布局展开的 `[data_count][enc=6][frame_len][phys][width]` 按本节顺序理解（width 是 enc=6 特有字段，跟在 flags 后）；其余帧的 `[...]` 均指本公共头

#### 4.3.0b 公共字段二进制格式（v1.1 新增，v1.3 修订）

> **全局字节序声明（v1.3）**：v5 全格式（.pax 与 .idx 两个文件、所有帧、所有字段）**统一小端 LE**——含 keys/i64、payload 平铺向量、质心矩阵、位图字节内 bit 序（LSB-first）、varint 多字节组。跨文件跨帧无例外。

| 字段 | 格式 | 说明 |
|---|---|---|
| **validity** | `[is_null: u8 × ⌈n/8⌉]` | 位图，bit=1 表示 null；bit 序与行号对应 |
| **zone_map** | `[has_stats: u8][if has_stats: min(16B)][max(16B)][null_count: u32][distinct_count: u32]` 固定 41B（has_stats=0 时仅 1B，其后整节不存在）。min/max 各 16B：定宽类型左对齐 LE 有符号、高位补零；f32/f64 **按 IEEE 位模式的无符号序**存储原值 4/8B（**NaN 不参与 min/max——v1.5 统一约定：zone_map 只统计非 NaN 值的范围，NaN 行数计入 null_count 之外的正常行数**；与 FLOAT_XOR 帧同一约定，v1.4 旧文"只参与 max"作废）；varlen 取字典序前 16B（不足补零，截断只降剪枝精度不损正确性——剪枝是提示不是承诺）。null_count/distinct_count 用 u32（块内行数上限 u32，u64 浪费） | v1.3 写死逐字节布局（v1.1 版"统一 16B"语义含糊） |
| **offsets** (var) | `[base: u32][deltas: varint × data_count]`（共 data_count+1 个 offset；**v1.12 统一记法——§7.9 代码级演练发现 F5：原 "deltas × (n-1)" 的 n 指 offset 数、§4.3.4 LIST 的 n 指 data_count，两处记法冲突，统一后 deltas 数 = data_count，n+1 个 offset 与 LIST 同款 Arrow 模型**） | 差分编码：首值原样，后续 varint(delta)；varint = 变长 u32（每字节 7 位数据 + 1 位继续位，**继续位 = bit7（0x80），低位字节组在前（LEB128 惯例），v1.12 钉死——演练确认原文未写继续位位置**；超过 5 字节仍无终止 = 溢出 u32，读侧响亮报错） |
| **codebook** (dict) | `[distinct: u32][每条: len(u8) × bytes]` | 按出现顺序编码；**0 号保留给 null，真实符号 1~distinct 映射**（v1.6 同步 4.3 表 null 占位规则，旧文"0~distinct-1"作废） |
| **bitmap** (帧内大位图封装) | `[is_comp: u8][raw_len: u32][comp_len: u32][payload]` | is_comp=1 时 zstd L3 压缩；is_comp=0 时原样（comp_len==raw_len）。**v1.6 裁决保留**：消费者 = 大位图载荷（deleted 位图 >4KB 时、bloom 落盘位图可选压缩）；validity 小位图（≤⌈n/8⌉ 直接存）与 fixed 小 deleted 位图不用此封装，避免每帧固定开销 |

#### 4.3.1 enc_tag 10 FLOAT_XOR 详细

- **原理**：利用浮点数 XOR 前导零进行块内压缩，类似 Gorilla/Chimp
- **帧体**（v1.7 修：补 validity——v1.6 走了 FSST 漏了 FLOAT_XOR，4.3 表有 validity? 但详细帧体漏写）：
  ```
  [公共头 11B]                         # enc=10, data_count, frame_len, phys (0/1), flags
  [base: 8B 或 4B]                     # 第一个值原样（按 phys 宽度）
  [leading_width: u8]                  # 全局统一位宽（v1.6 写死：本帧所有值的前导零计数都用 leading_width 位存储——非每值自带计数；0 值特殊码 = 计数全 1 + meaningful 长度 0。**v1.12 补值域——§7.9 代码级演练发现 F8：f64 帧 leading_width ≤ 63、f32 帧 ≤ 31（前导零计数上限 = 64/32 减 1，63 是合法计数故不能借全 1 位型）；leading_width = 0 仅允许单值帧（count=1，位流为空）；越界读侧响亮报错**）
  [validity?]                           # 若 flags.bit0=1（v1.7 补——v1.6 漏写，导致含 null 浮点列无法解析）
  [xorpacked: bytes]                   # 位流：每值 [前导零计数(leading_width 位)][meaningful bits 长度(6 位)][meaningful bits(变长，LE 位序，跨字节连续)]
  [zone_map]                           # 同公共格式
  ```
- **适用**：时序数据、传感器数据、科学计算
- **预期压缩比**：50-70%（vs 裸 F64）
- **roundtrip 要求**：`decode(encode(x)) == x` 逐位相等（无损）；NaN payload 保留但 **NaN 不参与 zone_map min/max**（v1.5 与 4.3.0b 统一：zone_map 只统计非 NaN 范围）
- **实现**：~200 行（Chimp 简化版），不使用外部 crate

#### 4.3.2 enc_tag 11 FSST 详细

- **原理**：段级符号表 + 引用序列（类似字典但支持变长符号）
- **帧体**（v1.6 修正：补公共头同步 + 转义长度写死 + 符号长度校验）：
  ```
  [公共头 11B]                     # enc=11, data_count, frame_len, phys, flags（flags.bit0 恒 0——FSST 无 validity）
  [sym_count: u8]                   # 符号数量（≤254；v1.4 修正——0x00 转义、0xFF null 哨兵各占一格，1..sym_count 有效索引，sym_count 最大 254）
  [sym_1_len: u8][sym_1_bytes]   # 每个符号，**编号与引用索引对齐**（sym_i = 引用流索引 i，v1.7 修正命名——原 sym_0 起编但有效索引从 1 起，错位一格；长度 1-8 字节，读侧遇 len=0 或 >8 响亮报错）
  ...
  [ref_stream: bytes]              # n × u8 引用流；0x00=转义（**后跟原文字节，固定 1 字节，v1.6 写死 FSST 论文语义**）；null 行占位 = 0xFF（v1.3 定义：解析器见 0xFF 直接置 null，不查符号表——0x00 已被转义占用，0xFF 保留哨兵）
  [zone_map]                        # v1.6 补（v1.5 漏写帧尾，frame_len 口径不清）
  ```
- **适用**：高重复字符串（分类字段、JSON 路径、URL）
- **实现**：引入 `fsst` crate（Apache-2.0）做符号表构建，**序列化格式用我们的帧体**（fsst crate 的符号表内存布局不直接落盘，适配层负责转换）
- **预期压缩比**：70-80%（vs UTF-8）
- **roundtrip**：decode(encode(x)) == x **逐位相等**（含 NaN payload——实现侧警告（§7.9 代码级演练 F10 抓获）：位重解释必须 `from_bits/to_bits`，`as f64` 是数值转换会毁 payload）；ref_stream 值数 = data_count（含 null 占位；**无 validity——null 仅 0xFF 哨兵，v1.6 删旧句"按 validity 对齐"**）。**v1.12 修"长度 = data_count"矛盾——§7.9 代码级演练发现 F3：0x00 转义后跟 1 原文字节使该值占 2B，流字节数 = data_count + 转义数（变长），"长度 = data_count"仅在无转义时成立；读侧必须按"解出 data_count 个值"消费而非按 data_count 字节定长跳过，否则转义值错位**。每值恰一个引用（符号 ≤8B 或转义字面量 1B）——**多符号长值（URL/JSON 路径场景）本帧体不覆盖，长值走 enc 7/9；若 batch-2 实测需要多符号值，以 idx 同款演进通道补 [值 offsets 节] 再议（v1.12 记录边界，不阻塞冻结）**

#### 4.3.3 enc_tag 12 VECTOR 详细

- **原理**：列式存储向量 + 可选 IVF 索引旁车（v1.1 修正：HNSW **不入格式**——运行时内存索引，重启重建；持久化向量索引只有 IVF）
- **帧体**（v1.4 修正：删除重复的 validity，按公共头 + 帧体特有字段展开）：
  ```
  [公共头 11B]                         # enc=12, data_count, frame_len, phys, flags (bit0=has_validity, bit1=has_ivf)。**v1.12 钉死 phys 值——§7.9 代码级演练发现 F9：附录 C 无 VECTOR PHYS 编号，原文未定义本帧 phys 字节填什么；裁决：VECTOR 帧 phys 恒 0（占位，向量元素类型由帧内 scalar_type 表达），读侧不校验该字节、写侧恒写 0**
  [dim: u16]                          # 向量维度
  [scalar_type: u8]                   # 0=f32, 1=f16, 2=f8
  [quant: 8B × dim]                   # 仅 f8：per-dim 参数（**v1.12 钉死拆分——§7.9 代码级演练发现 F4：每 dim 8B = [scale: f32 LE][zero_point: f32 LE] 交替 × dim**；f32/f16 省略）
  [validity?]                          # 若 flags.bit0=1，按 §4.3.0a 统一规则（v1.7 统一措辞——原"payload 前接 validity"易误读为 validity 属于 payload）
  [payload: bytes]                    # 平铺向量数据（不含 validity）
  [ivf: 可选节]                       # 若 flags.bit1=1：
    [k: u16]                         # 质心数
    [centroids: k × dim × f32]       # 质心矩阵
    [assignments: n × u16]            # 桶号；0xFFFF=null 哨兵
  [zone_map]
  ```
- **适用**：向量检索、Embedding 存储
- **精度配置**：per-column scalar_type；f8 依赖 quant 参数精确反量化，召回率基线见 7.5
- **per-column 索引开关**：IVF 存在与否由**列帧头 flag 位**表达（帧头 1 bit），不用文件级 flags——不同向量列可独立建/不建索引
- **预期**：与 Lance v2 对标，存储减半、检索同速
- **混合检索一致性（v1.11 新增，batch-3 验收场景）**：向量检索 + 结构化谓词的组合查询，执行顺序契约 = **先结构化剪枝（zone_map/bloom/键区间）→ 再 IVF 桶选择 → 最后扫描层三层删除合并（§4.4.1 公式对向量列同样适用）**。这保证 pre/post-filter 两难题在 PKS 的答案是结构性的：谓词先剪块，剪剩的块才进桶选择，删除一致性由扫描层统一兜底。带谓词召回口径进 §7.5 召回率基线（"带谓词的召回率"单列，不带谓词的召回率不能代表混合场景）

#### 4.3.4 enc_tag 13 LIST 详细（v1.11 新增——嵌套类型之一）

- **原理**：Arrow offset 模型——变长列表 = 每行一个 offset 对 + 子值连续平铺。**不用 Parquet D/R repetition/definition levels**（那套机制与"帧自描述 + 可跳过"原则冲突：读单个子值需要全局 levels 上下文；offset 模型读侧只需本帧 offset 数组）。
- **帧体**：
  ```
  [公共头 11B]                     # enc=13, data_count, frame_len, phys=25(NESTED), flags（bit0=有 validity；嵌套帧无 ivf 无 region CRC，bit1/bit2 恒 0）
  [list_offsets]                   # 4.3.0b varlen offsets 同款：[base: u32][deltas: varint × n]——n+1 个 offset（data_count+1 个），第 i 行列表 = 子列帧值域 [offsets[i], offsets[i+1])；空列表 = offsets[i]==offsets[i+1]；null 行（validity=1）offset 对内容未定义，读侧必须跳过不解释
  [validity?]                      # 若 flags.bit0=1（行级 null：整个列表缺失，区别于空列表）
  [子列帧 × 1]                     # 一个完整列帧（enc 6-14 任意，含公共头+frame_len）——子列帧 data_count = offsets[n]（= 所有列表长度之和），**子列帧可以是 LIST/STRUCT（递归嵌套）**
  [zone_map]                       # 恒 has_stats=0（1B）——列表无统计语义，不参与剪枝
  ```
- **递归深度上限 32**：写侧超限响亮报错；读侧深度计数超限响亮报错（防恶意文件栈溢出/内存炸弹）。**每个子帧自带 frame_len，递归解析在任意层可整体跳过**——不理解嵌套的消费者（如只投影标量列的扫描器）按 frame_len 一步跨过整棵子树，零递归成本
- **null 单源原则（继承 §4.3.0a）**：行级 null 只用 validity 表达；子值级 null 在子列帧自己的 validity/哨兵表达；offset 对内容不承担 null 语义
- **roundtrip 要求**：decode(encode(x)) == x 结构相等（逐层 offset、逐子值）；null 行/空列表/嵌套 null 三态必须可区分
- **适用**：ARRAY、JSON 数组、多值标签、时序多维通道

#### 4.3.5 enc_tag 14 STRUCT 详细（v1.11 新增——嵌套类型之二）

- **原理**：帧内字段名节 + 定长子列帧并排——STRUCT 自描述到"不看 schema 也能枚举字段名与每字段类型"（帧自描述原则贯穿到嵌套层）。**MAP = LIST of STRUCT（key/value 两字段），不设独立 MAP 帧**——映射损失为零（Arrow List<Struct> 同构），少一个帧类型少一分解析器负担。
- **帧体**：
  ```
  [公共头 11B]                     # enc=14, data_count, frame_len, phys=25(NESTED), flags（bit0=有 validity；bit1/bit2 恒 0）
  [field_count: u16]               # 字段数（≥1；=0 响亮报错——空 STRUCT 用 SQL 层类型表达，格式不承载）
  [字段名节]                       # 4.1.2 同款：[len: u32][name: utf8] × field_count；字段名唯一（重复响亮报错）
  [validity?]                      # 若 flags.bit0=1（行级 null：整个 STRUCT 缺失）
  [子列帧 × field_count]           # 每字段一个完整列帧（enc 6-14 任意，递归允许）——**所有子列帧 data_count 恒等 = 本帧 data_count**（STRUCT 每行同构，与 LIST 的变长 offsets 本质不同），读侧校验不等响亮报错
  [zone_map]                       # 恒 has_stats=0
  ```
- **递归深度上限 32**：同 LIST
- **null 单源原则**：行级 null 只用 validity；字段级 null 在各子列帧自己的 null 表示里；STRUCT 层无哨兵
- **roundtrip 要求**：decode(encode(x)) == x 结构相等（字段名/字段序/逐字段值）；null 行/全 null 字段区分可保
- **适用**：STRUCT 列、JSON 对象、复合事件、MAP（经 LIST of STRUCT）

#### 4.3.6 region CRC 节（v1.11 预留位定义——完整性超车项的格式占位）

- **是什么**：列帧内各数据 region 的独立校验节——Parquet 页级 CRC 的同粒度对应物，把"块级 CRC 损坏定位粗"（§3.4 已知权衡）细化为"帧内 region 级"。
- **格式（flags.bit2=1 时存在，位于数据载荷之后、zone_map 之前——遵从 §4.3.0a 帧内段序总规则的"可选节"位置）**：
  ```
  [region_count: u16]
  [region_entry × region_count]    # 每条：[region_offset: u32][region_len: u32][crc32: u32]——offset 相对数据载荷首字节
  ```
- **定位是占位不是承诺**：本节只冻结 bit2 语义与节布局，**实现排 batch-4+，按 batch-1~3 实测的损坏定位需求决定做否**（超车项纪律：实测数据决定取舍）。写侧 v5 恒写 bit2=0；读侧遇 bit2=1 按本节布局解析（前向兼容由冻结时点保证——开源后读到 bit2=1 的文件必然出自实现本节的后续版本）
- **与块级 CRC 的关系**：region CRC 命中失败 → 定位到帧内 region；块 CRC 失败但 region 全过 → 头部/固定字段损坏。两层互补不互替


### 4.4 idx v3（索引文件）

```
[PXI1 magic: 4B][version: 4B = 3][seq: u64][stats_mode: u8][reserved: 3B][num_blocks: u32][header_crc32: 4B]
                         # 头 28B（v1.7：num_blocks 入头——v1.6 走查表写"num_blocks 自 .pax 头"违反自家"零跨文件数据依赖"标准，idx 无法独立解析；入头后 idx 自包含，open 时与 .pax 头 num_blocks 做配对校验（不等=响亮报错），冗余 4B 换自包含）
                         # stats_mode: 0=无统计, 3=bloom（1/2 已废弃，遇之响亮报错）
                         # header_crc32 覆盖前 24B（magic+version+seq+stats_mode+reserved+num_blocks），自身不参与
[bloom 参数节]           # 仅 stats_mode=3：[bits_per_key: u16][hash_seed: u64][algo: u8] 共 11B（algo 0=双哈希 SipHash-1-3）
[基表条目 × num_blocks]  # 每条 28B: offset u64 + block_len u32 + key_min i64 + key_max i64；条目数 = idx 头 num_blocks（idx 自包含；open 时与 .pax 头配对校验，不等=响亮报错——v1.9 同步 v1.7 入头语义，旧注"= .pax 头"不精确）
                         # block_len bit31 = overlaps 标志（idx 读侧跳块前 mask 0x7FFF_FFFF；块帧内 block_len 恒不置 bit31）
                         # key_min/key_max 为纯键值无复用位
[统计节头]               # 仅 stats_mode=3：[num_indexed_columns: u32][indexed_col_ids: u32 × num_indexed]——**索引列在此显式列出**（v1.6 写死：索引列 = 建表时 schema 标记 indexed 的列，缺省为主键列；条目展开依赖 num_indexed，其位置在统计条目之前，无循环）。**indexed_col_ids 值域 = 列序号 ∈ [0, num_columns-1]（闭区间，共 num_columns 个合法值；v1.9 改闭区间记法——Rust `0..n-1` 是左闭右开漏末列；与列名节/列帧同序；读侧遇越界值响亮报错）**。**v1.11：索引列限定为标量列（enc 6-12）——嵌套列（enc 13/14）与 VECTOR 列禁止入 bloom（嵌套无标量语义，VECTOR 已有 ivf），写侧遇嵌套列标记 indexed 响亮报错；读侧遇嵌套列 id 出现在统计节头响亮报错**
[统计条目 × num_blocks × num_indexed_columns]  # bloom 条目：每块每索引列 [is_present: u8][若在: bitmap_len: u32][bytes]——**条目自带长度**（v1.6 走查抓错：v1.3-v1.5 写"num_bits = row_count × bits_per_key"，但 v1.4 基表条目 row_count 已换 block_len，idx 内无 row_count，位图长度实际依赖块帧数据=跨文件依赖；改为 bitmap_len 显式入盘后每条目自描述，写侧按 row_count×bits_per_key/8 算，读侧不依赖任何外部字段）
[列统计节]               # 仅 stats_mode=3（v1.13 扩——吸收 idx v2 PXS1 统计节语义，LazyPaxSource 免解压聚合依赖）：[stat_cols: u32][每列 × stat_cols: 每块 × num_blocks 条 [null_count: u32][distinct_count: u32]]——**列序 = .pax 列名节同序（stat_cols 恒 = num_columns，open 配对时校验，不等=响亮报错）；字节推进自包含（stat_cols 先行声明），条目数 = stat_cols × num_blocks**。u32 口径（块行数上限 u32，distinct ≤ 行数——v2 的 u64 收缩一半，值域无损）。列统计先于/后于 bloom 条目的歧义：**本节恒在 bloom 条目之后**（文件尾），读侧两节顺序由布局表固定。mode=0 时无本节（LazyPaxSource 回归解压聚合，写侧恒写 mode=3）。
                         #
                         # v1.13 补（行业对照后的关系定义）：
                         # ① **与 zone_map 的关系 = 同一写时事实的两个投影，非第二真相源**。zone_map（帧尾 41B，含 min/max/null/distinct）服务**扫描期**剪枝（读帧顺带，O(1) 帧尾）；本节服务**规划期**跨文件聚合（idx 单文件顺序读，规划期不打开 .pax 数据——Iceberg manifest 同构设计：DataFile 携带 value_counts/null_value_counts/lower_bounds/upper_bounds，"planning without opening data files"）。§4.4.1 砍 idx DV 的裁决理由（可变删除状态的第二真相源）**不适用于不可变派生统计**——两处同源同写，compaction 重写块时按 §4.4.1 既有义务同步更新。
                         # ② **全列覆盖语义**：本节覆盖嵌套（enc 13/14）与向量列（它们 zone_map 恒 has_stats=0 无统计，但 null_count 在本节有效）；嵌套列 distinct_count = 行级值 distinct（整个列表/结构体为一个值参与计数）——恰好补上嵌套列规划期统计空缺。
                         # ③ **Parquet 对照与场景差异**：Parquet 统计全在数据文件 footer（Statistics struct：min/max/null_count/distinct_count），无旁车——单文件场景 footer 一次 seek 足够；且其 distinct_count 实践中通常 unset（精确计数贵，多数 writer 只填 null_count+min/max）。PKS 是多文件物化（tpch 120 文件）+ 规划期跨文件聚合 → 旁车收益真实（v2 PXS1 已验证）。两种模式都是行业正解，按场景选择。PKS distinct 保持写时精确实算（v2 同源，LazyPaxSource 依赖）
```

> **v1.13 勘误说明（冻结封卷勘误窗口——batch-1 写盘前修正，idx v3 零落盘文件零实现，此变更不构成格式演进）**：原 v1.12 冻结版 idx v3 无列统计节，直接落盘会使 LazyPaxSource 免解压聚合失效（Q2/Q19 实测 15~25ms 统计税回归，plan44 W1 优化成果丢失）。用户拍板"冻结声明晚没事，性能提升优先"——列统计节并入 v3 布局如上。此后 idx v3 若再变 = 真版本演进（bump idx version 4，§4.7.1 通道三）。

- **idx version 独立演进（v1.5 写死）**：idx version 与 .pax version 是**两个独立版本空间**；v5 格式读写只接受 idx version=3，其他值响亮报错。未来 idx 独立演进（如 bloom 参数扩展）→ bump idx version 并在 .pax 不变的前提下由读侧分发
- **seq**：与 .pax 文件头 seq 对齐，open 时校验配对，不配对响亮报错（.pax 40B 头 seq_low+seq_high 拼为 u64 与本字段全等比较）
- **header_crc32**：索引文件头校验（修复"idx 损坏静默降级"问题）
- **自描述**：idx 自己描述有哪些节（stats_mode + 参数节 + indexed 列表全在 idx 内），不依赖 .pax 文件头的 flags 越权描述
- **基表条目**：offset = 块首绝对偏移；block_len 与块帧同字段（跳块不必读块头）；key_min/key_max 冗余自块帧 keys 首尾（剪枝不读块）。**v5 不做条目剔除**——全删块照常留条目（读侧按位图跳过），条目回收是 batch-4/5 compaction 职责
- **解析器走查表（v1.7 走查更新——执行 §7.9 第一轮暴露 num_blocks 跨文件依赖，已修复为 idx 自包含；v1.10 修记法）**：头 28B（已含 num_blocks，idx 自包含）→ stats_mode=3? +11B 参数 → num_blocks×28B 基表 → stats_mode=3? +4B num_indexed +4×num_indexed 列号 → num_blocks×num_indexed 个 bloom 条目（每条**变长前缀**：is_present=0 → 1B；is_present=1 → 1B+4B+bytes，**v1.7 修**——原"定长 1B+4B"与正文"若在"变长语义矛盾，改为变长省空间）。**每步字节消费量只依赖已读字段或本条目自带字段，零跨文件数据依赖、零向前依赖。**
  - 误判率承诺：bits_per_key=10 时 ≈1%，文档标称与实现测试同源
  - **重建确定性**：同数据 + 同 hash_seed → 同位图（参数入盘保证跨版本跨实现重建一致）
- **删除向量**：已砍（见 4.2 块帧 deleted 位图说明）

### 4.4.1 增量删除协议（v1.3 补全——砍 idx DV 后的完整替代，否则删除/更新维 7 分无法兑现）

**核心问题**：块帧落盘后不可变，`DELETE` 不能改块内位图。答案 = **三层合并**（列存标准做法，RocksDB/Parquet+delta 同构）：

```
可见行 = ¬(块帧位图 ∪ 热区删除集 ∪ WAL delta_keys 重放集)   # v1.5 修正公式（v1.3 版"块帧位图 ∪ ¬…"混合极性易误读：三者都是删除集，可见行 = 删除并集的补）
```

> **合并的行号对齐前提（v1.12 补——§7.9 代码级演练发现 F2）**：公式三项不同空间——块帧位图按**行号**，热区/WAL 按 **key**。实现必须先做 key→row 解析（keys 块内有序可二分；key 命中 → 对应行置删，同键重复值全删；key 不在本块 → 无操作非报错，删除集是表级的）再取并集，直接按位并集是错的。

| 层 | 载体 | 生命周期 | 格式 |
|---|---|---|---|
| **持久层** | 块帧 deleted 位图 | 落盘即冻结，compaction 时才重写 | 4.2 已定义 |
| **内存层** | 热区删除集（`HashSet<key>` / 每 block 位图缓存） | 进程内实时；热区 rotate 时随块写死进位图 | 不入盘（易失，由 WAL 层兜底） |
| **WAL 层** | delta_keys（既有机制） | 崩溃恢复窗口：重启重放 WAL 重建内存层 | **复用现有 WAL entry，不定义新格式**——删除动作是既有 `WalEntry::Delete`，本协议只约定"重放时把 key 并入热区删除集"的语义 |

**读路径合并规则**：
1. 冷区块：读块帧位图（持久层）→ 若该块有内存层增量（热区 rotate 后新删的冷区 key，按 block_id 索引的内存位图）→ 两者按位 OR
2. 热区：内存层全权（bitcask 可变，无块帧位图）
3. **不扫 WAL**：WAL 只在重启重放时进入内存层，正常查询路径零 WAL 接触（性能保证的根因）

**compaction 触发**（batch-4/5 异步 compaction 的输入契约，本节只定义何时必须触发）：
- 任一 block 内存层增量删除位图置位数 > 块内行数 50%，或全表增量删除行数 > 阈值（默认 10 万行，可配）→ 该块入 compaction 队列
- compaction = 重写块帧（位图合并进列数据、墓碑行物理清除、idx 条目同步更新 + seq bump）

**为什么不引入 idx DV 节**（裁决记录）：DV 节 = 把内存层增量持久化进 idx——但 WAL 已承担崩溃恢复，DV 与块帧位图构成第二真相源（v1.1 砍它的根因）；Iceberg 需要 DV 是因为它**无 WAL**（lakehouse 无写入日志，快照元数据必须自带删除信息），PKS 有 WAL（铁律 8：崩溃恢复只认 WAL），抄 DV 属重复建设。

### 4.5 Parquet 导出桥

```rust
// 导出接口（v1.6 明确：导出**可见行**——应用块帧位图 + 内存层删除，墓碑行不导出；
// PaxTable 必须携带内存层删除集（如 HotRegion::deleted_keys）才能实现可见行过滤；
// "交换走 Parquet"语义 = 交付干净数据集，物理行导出无消费者场景，不提供开关）
pub fn export_to_parquet(table: &PaxTable, path: &Path) -> Result<()> {
    // 1. PaxTable → Arrow RecordBatch（内存 Arrow 化）
    // 2. Arrow → Parquet（使用 arrow-rs ParquetEncoder）
    // 3. 写 .parquet 文件
}

// 导入接口
pub fn import_from_parquet(path: &Path, schema: &Schema) -> Result<PaxTable> {
    // 1. Parquet → Arrow RecordBatch
    // 2. Arrow RecordBatch → ColumnBlock（内存表示）
    // 3. ColumnBlock → PaxTable
}
```

- **定位**：生态互操作逃生门
- **语义**："交换走 Parquet，引擎内走 PAX"
- **嵌套类型映射（v1.11）**：enc 13 LIST → Arrow List（offset 模型 1:1 同构，零转换）；enc 14 STRUCT → Arrow Struct（字段名节 1:1）；MAP（LIST of STRUCT）→ Arrow Map。Parquet 侧经 Arrow→Parquet 转换（arrow-rs 承担 List/Struct/FixSizeBinary 的 Parquet 表达）；**LIST 元素为 VECTOR 帧的组合**（List<Vector>）导出时降级为 Arrow FixedSizeList<f32>——f8 量化向量先反量化再导出，量化参数不进 Parquet（Parquet 无对应表达）

### 4.6 兼容政策（v1.1 统一——消除 4.1/4.6/batch-1 三处矛盾）

**唯一真相：零包袱政策下，读侧只认 version=5（v5）与 version=4（过渡期）。**

| 场景 | 行为 |
|---|---|
| version=5 | 完整 v5 解析（seq 配对校验、**40B 头**、新帧 enc 10-12） |
| version=4 | **仅 batch-1 过渡期支持**（batch-1 结束时全量迁移完成，batch-2 起响亮拒绝）；**读侧按 32B 头解析**（v4 头布局摘要：`[magic:4B][version:4B][num_blocks:4B][num_columns:4B][block_rows:4B][block_bytes:4B][reserved:8B]` 共 32B——**前 24B 与 v5 同布局；24-31B 在 v4 为 reserved(8B)、在 v5 为 reserved(4B)+seq_low(4B)，按 version 分流后各自解释，禁止跨版本解释该段（v1.7 明示）**；完整 v4 布局以 plan37/现行 `pax_io.rs` 实现为准，本表仅为过渡期读侧摘要） |
| version<4 | 立即响亮报错（含迁移工具指引） |
| 写入 | 永远写 version=5；迁移完成后磁盘不存在 v4 |

**明确否决的旧承诺**（v1.0 文档 4.6 节"读取 v3 文件"条款作废——与零包袱政策矛盾，DeepSeek 评审确认）：
- ❌ ~~读取 v3 文件：version=3 时忽略 seq/flags/bloom，块 CRC 校验~~ → v3 走迁移工具，不走读路径
- ❌ ~~迁移工具支持双向（v5→v4 降级）~~ → **不支持**，零包袱 = 不维护 v4 写路径；回滚 = 回退到迁移前备份，不是格式降级

### 4.7 冻结后演进政策（v1.11 新增——把零包袱速度制度化带过冻结点）

> 本节回答："开源冻结后，格式还能不能长？" 答案：**能，且必须有序**。三条演进通道 + 一条边界声明。

#### 4.7.1 三条演进通道（都不需要 bump .pax version=5）

| 通道 | 载体 | 机制 | 已有先例 |
|---|---|---|---|
| **新 enc 挂载** | .pax 列帧 enc_tag | enc 15+（13/14 已用于 LIST/STRUCT）：新编码器以新 enc 号挂载，旧文件零迁移 | enc 8/9（FORBP/字典帧）零版本变更落地 |
| **新 PHYS 挂载** | .pax 列帧头 phys 字段 | PHYS 26+：新物理类型（如未来 INTERVAL、I256），编号冻结后不可复用 | PHYS 12-24（Phase A 扩容） |
| **idx version bump** | .idx 文件 version 字段 | 稀疏主键旁车、idx delta 编码、bloom 参数扩展 → idx version 4/5/…，.pax 不动 | §4.4"idx version 独立演进"（v1.5 写死） |

#### 4.7.2 新 enc/PHYS 挂载规则（写死，防"变成下一个 Parquet"）

1. **读侧**：遇未知 enc/PHYS → **响亮报错**（错误消息含 enc/PHYS 值 + 建议升级提示），禁止静默跳过、禁止按猜测布局解析
2. **写侧**：新 enc/PHYS **默认关闭**，建表 DDL/表级配置显式 opt-in 才启用——旧版本写出的文件永远可被旧读侧完整消费
3. **帧自描述不变式**：新 enc/PHYS 的帧必须携带公共头 11B（enc_tag/data_count/frame_len/phys/flags）——**不理解新 enc 的消费者仍可按 frame_len 整帧跳过**，这是嵌套帧/超车项能增量落地的结构前提
4. **挂载登记**：新 enc/PHYS 号进附录 B/C 表（含帧布局/出处/roundtrip 要求），编号一经分配不可复用不可重定义

#### 4.7.3 格式边界声明（plan46 与 plan54 的分界线）

plan46 只管**盘上字节与跨实现重建一致性**；**进程内查询语义归 plan54（PKS 类型系统规格）**：

| 归 plan46（本文档） | 归 plan54（类型系统规格） |
|---|---|
| PHYS 集合与帧布局（附录 C） | PHYS→SQL 类型映射（I64→BIGINT？STR→VARCHAR？） |
| 排序序与 zone_map 比较语义（附录 D——盘上 min/max 怎么算） | collation / Unicode 归一化 / 大小写规则 |
| bloom 哈希输入字节口径（附录 D——跨实现同位图承诺的输入侧） | NULL 三值逻辑 / 聚合 NULL 处理 / ORDER BY NULL 位置 |
| 类型-编码适配矩阵（附录 E——非法组合读侧报错） | 隐式/显式转换矩阵 / CAST 语义 / 精度舍入 |
| PHYS→Arrow/Parquet 映射（附录 F——导出桥交付物） | 类型修饰符（VARCHAR(n)/DECIMAL(p,s)）/ UDT / DOMAIN |
| 嵌套帧结构与深度上限 | 嵌套的 SQL 语法（`->`/`[]` 存取）与查询语义 |

> **一句话边界**：改了会影响"另一个进程读同一文件得到不同结果"的 → plan46；只影响"本进程怎么算"的 → plan54。两层文档通过附录 C（PHYS 清单）与附录 D/E/F（字节口径）交接，plan54 不得定义与 plan46 冲突的存储行为。

---

## 5. 性能评估方案

### 5.1 真实锚点（已有实测数据）

以下为仓库中已有实测记录的性能锚点，用于验证设计合理性：

| 指标 | 场景 | 实测值 | 出处 |
|---|---|---|---|
| 字典帧 vs 回落 | SF=10 TPC-H，低 NDV 错误回落 V4_VAR | 回落场景总时间 +16.4% 退化（1931→2248ms）→ 字典帧适用判定应放宽，勿回落 | plan43 E3-2 |
| v2 解压税 | SF=0.5 TPC-H | v2 盘格式导致地板失真 | plan33 门 #4 |
| 物化吞吐 | SF=300 TPC-H 全量物化 | 87min，free 稳 28-30GB | commit 22bd43f4 |
| 内存峰值 | SF=0.5 TPC-H 22 查询 | PeakWorkingSetSize 7.35GB | tpch_report.md:443 |

### 5.2 目标指标（待 batch-1 落地后实测验证）

| 维度 | 指标 | 基线（v4） | 目标（v5） | 测量方法 |
|---|---|---|---|---|
| **压缩率** | 文件大小 vs 原始 | **1.6~2.0x**（v4 绝对压缩率，按类型见 5.4——v1.7 修正：v1.6 误把 v5/v4 比率填进基线列） | v5 绝对值 = 浮点 2.5x/字符串 3.2x/混合 2.0x，**相对 v4 提升 1.25~1.6x** | `du -b` 对比 |
| **压缩吞吐** | MB/s | 80 MB/s | 120 MB/s↑ | 写 10GB 计时 |
| **解压吞吐** | MB/s | 200 MB/s | 250 MB/s↑ | 读 10GB 计时 |
| **扫描吞吐** | 行/s | 50M 行/s (SF=10 Q1) | 80M 行/s↑ | cargo bench |
| **点查延迟** | ms (P50) | 2.1 ms | 0.8 ms↓（bloom 命中） | 1000 次随机键 |
| **Bloom 命中率** | % | N/A（不落盘） | 85% | 过滤掉块数/总块数 |
| **内存占用** | MB/百万行 | 45 MB | 40 MB↓ | RSS 监控 |
| **写入放大** | 写入/原始 | 1.8x | 1.5x↓ | delta 覆盖写实验 |
| **Arrow 进出口税** | 相对 plan51 基线 | - | batch-1 后同基座复测 P0/P1，**不退化 >10%**（v1.5 改口径：原"<5ms 绝对值"与 §2.4 的相对提升实测口径不一致；格式换代改的是存储层，判据应为基线保持而非绝对延迟） | dsqp_e2e_bench 复测 |
| **嵌套帧 roundtrip** | 结构相等率 | N/A（新能力） | 100%（含 null 行/空列表/嵌套 null 三态、深度 32 边界、非法深度 33 拒绝） | batch-4 交付，逐帧锚定（§7.3 纪律） |

> ↑ 表示相对基线提升，↓ 表示降低

### 5.3 测试数据集

| 数据集 | 规模 | 用途 |
|---|---|---|
| TPC-H SF=10 | 约 10GB | 通用压缩/扫描基准 |
| TPC-H SF=100 | 约 100GB | 大规模吞吐基准 |
| 时序数据 | 100GB 浮点列 | FLOAT_XOR 专项 |
| 字符串分类 | 50GB 高重复串列 | FSST 专项 |
| 向量检索 | 10M × 512 维 | VECTOR 专项 |
| 混合负载 | 20GB 混合类型 | 综合基准 |

### 5.4 基线对比（设计目标）

| 数据类型 | v4 (FORBP+字典) | v5 (FLOAT_XOR+FSST) | Parquet (zstd) | DuckDB |
|---|---|---|---|---|
| 浮点 (100GB) | 1.8x | 2.5x↑ | 2.0x | 2.3x |
| 字符串 (50GB) | 2.0x | 3.2x↑ | 2.2x | 2.8x |
| 混合 (20GB) | 1.6x | 2.0x↑ | 1.8x | 1.9x |

### 5.5 测量环境（v1.2 修正：按 AGENTS.md 本机实测口径）

- **硬件**：本机 47GB 内存（Win32_OperatingSystem 口径 47.1；重启干净基线 free ~38GB，桌面常驻 ~9GB）+ NVMe SSD
- **软件**：Rust（linker 固定 VS18 Insiders），cargo bench 自动化
- **本机纪律**（AGENTS.md 硬约束）：一切 cargo 前置 `CARGO_BUILD_JOBS=4`；起跑前过内存核算门（free ≥ 预估峰值 + 3~8GB 余量）；测试批次/bench 独占运行不并行
- **参数**：行组默认 8192 行，块缓存 2GB（`PKS_BLOCK_CACHE_MB` 默认 2048MB）
- **口径**：每项测试重复 10 次取中位数；测试前清缓存（**Windows 环境等价操作**：`RAMMap` Empty Standby List / 重启测试进程，v1.6 澄清——本机是 Windows，`drop_caches` 是 Linux 命令不可用）；**性能结论双口径标注**（存储微基准不含 DSQP 解析 / dsqp_e2e_bench 端到端，沿用 plan51 §七纪律）

---

## 6. 百家出处对照

| 设计点 | 来源系统/论文 | 我们适配点 | 评分依据 |
|---|---|---|---|
| 帧族 enc_tag 空间 | Parquet (enc 空间弹性) | enc 6-12 增量挂载，零版本变更 | 演进/兼容 +9 |
| 双 header 交替 | DuckDB (h1/h2 交替) | seq 戳对（.pax/.idx 配对） | 完整性 +1 |
| 行组分级 | ClickHouse (granule) + DuckDB (row group) | block_rows + block_bytes 双阈值 | 扫描吞吐 +1 |
| 块 CRC | Parquet (page) | 块级 CRC32 | 完整性基准 |
| bloom 持久化 | Parquet (BloomFilter) | idx mode=3 bloom 档 | 点查/剪枝 +2 |
| 删除位图（唯一源） | Iceberg v3 DV 思想（简化：砍 idx DV 节，块帧位图即真相，增量走 WAL delta_keys） | ⌈n/8⌉ 位图 + 全删哨兵 | 删除/更新 +2 |
| FLOAT_XOR | DuckDB (Chimp/Patas) | enc 10 XOR 压缩 | 压缩率 +1 |
| FSST | VLDB 2020 + DuckDB | enc 11 符号表 | 压缩率 +1 |
| 向量列帧 | Lance v2 + USearch | enc 12 VECTOR | AI 原生 +3 |
| 稀疏索引 | ClickHouse (marks) | idx key_min/key_max 剪枝 | 点查/剪枝基准 |
| 分区裁剪 | Iceberg (manifest) | flags 控制可选节 | 元数据效率 +1 |
| Parquet 导出桥 | DuckDB (Parquet 桥) | COPY TO parquet | 生态互操作 +1 |
| 嵌套帧（offset 模型） | Arrow offset 模型（非 Parquet D/R levels） | enc 13 LIST / enc 14 STRUCT，帧内递归（v1.11） | 完整性 +1 |

---

## 7. 整理注意点清单

### 7.1 迁移工具风险

- **风险**：迁移工具自身 bug = 全库风险（DuckDB/Iceberg 迁移器是重灾区）
- **防护**：
  - 工具必须带 roundtrip 自测（写 → 读 → 比对）
  - 迁移前后文件 checksum 记录
  - 支持 dry-run 模式（只报告不执行）

### 7.2 基准口径一致性

- **风险**：v2/v4 混布毁口径事故（plan33 归因）
- **防护**：
  - 每次格式变更后必跑 SF=0.5 基准
  - 基准数据集必须全部 v5 格式
  - 对比报告存档

### 7.3 规格与代码同步

- **风险**：spec 漂移
- **防护**：
  - 每个帧布局一个 roundtrip 测试锚定（本会话 40+ 测经验）
  - 测试驱动开发（TDD）：先写测试再改实现

### 7.4 评分诚实标注

- **风险**：设计分 vs 实测分混淆
- **防护**：
  - 文档明确标注：v5 为设计分
  - 实施后更新为实测分
  - 每项含实现漂移风险警告

### 7.5 许可审计

- **fsst crate**：Apache-2.0，与项目兼容
- **f8 量化**：需验证召回率基线（Top-K 检索精度 vs 压缩率权衡）

### 7.6 性能评估注意事项

- **测量口径统一**：压缩率用 `du -b`，吞吐用 `cargo bench`，点查用 `criterion`
- **排除干扰**：测试前清缓存（Windows：RAMMap Empty Standby List / 重启进程；原 Linux `drop_caches` 命令不适用本机，v1.6 澄清）
- **统计显著性**：每项测试重复 10 次取中位数
- **双口径纪律**（v1.2 引 plan51 §七）：存储微基准（不含 DSQP 解析）与 dsqp_e2e_bench 端到端分开标注，引用数字必须注明口径
- **基准门**（v1.2 引 AUDIT-SOP 门 5）：性能基线 = `benches/reports/tpch_compare_sf10_20260906.md` 三方对拍（DuckDB/DataFusion 地板/PKS 全链）——batch 落地后每轮新测即更新该文件，回归 >10% 须解释；SF=0.5 是口径可比性惯例基准，两者不互替

### 7.7 编解码同源纪律（v1.2 新增——bitcask V3 类型错位教训）

- **教训**（plan51 2026-09-19 实锤）：bitcask 序列化 encode 按运行时类型写裸字节、decode 按 schema 读——类型不匹配（String 写 I64 列）时布局错位静默损坏（`row_codec.rs encode_v3_value` vs `fast_scan.rs decode_v3_typed`）
- **v5 结构性免疫的根因**：列帧 PHYS 在帧头自描述（每列一次 1B），读侧按帧头解释、不依赖外部 schema——这正是帧自描述的设计价值
- **纪律**：v5 全部 enc 帧的 roundtrip 测试必须含**类型错配注入用例**（写入方类型与 schema 不符时的行为断言：拒绝或显式降级，禁止静默错位）；迁移工具同要求（7.1 的 roundtrip 自测必须跨类型验证）。**嵌套帧追加（v1.11）：①子帧 enc/PHYS 与父帧语义错配注入（如 LIST 子帧声明为 enc 12 VECTOR 但父帧 offsets 语义不符）；②深度 33 注入（写侧必须拒绝）；③null 行 offset 内容垃圾注入（读侧必须跳过不解释）；④STRUCT 子列帧 data_count 不等注入（读侧必须响亮报错）**
- **同类隐患提示**：直连 BitcaskBackend 自行构造 CompactValue 的调用方（如 audit_log.rs:439）仍暴露在该 pre-existing 面下——存储层 encode/decode 同源化根治另行立项，不属本计划范围

### 7.8 处置注释与文档回写纪律（v1.2 新增——引 AUDIT-SOP 铁律 9 / plan51 回写惯例）

- **处置注释**：Phase A 删旧路径时，删除点与关键语义变化处留 `BATCH<N>-🔴-<M> 修复:原问题…现改为…` 式注释（中性陈述），防后续审核重复统计"已删的当未删"
- **文档回写清单**（batch-1 交付物新增，v1.2）：
  - `docs/architecture.md` 存储格式节（"每块 1024 行 / deleted u8×N / bloom 可选"描述随格式落地同步为 v5 语义）
  - `docs/roadmap.md` 版本行（格式 v5 与产品版本 v5.x 撞名——落地行需注明"PAX 格式版本 5"避免混淆）
  - `docs/plans/plan46`（本文件）实测分回填（§3.1 评分矩阵设计分→实测分）

### 7.9 从零解析器演练——冻结验收门（v1.6 新增——回应七轮"修复引入 bug"模式）

> **核心问题**：七轮评审证实"文字打补丁"边际收益为负——每轮都产生新遗留甚至新 bug（v1.3 +8、v1.4 符号位、v1.5 循环、v1.6 row_count 跨文件依赖），根因是**未从实现视角全局走查**。

**演练要求**：冻结前，**必须有一人从零写一个最小可解析器**（不要求完整实现，只验证所有路径可解析），走查以下锚点：

> **v1.12 措辞修订（用户拍板："一份资产两用"）**：从零解析器**不是可丢弃的验证工具，是生产解析器骨架的最小版本——保留并扩展，不另起炉灶**。落地位置 = 独立生产 crate `crates/pks-format`（零外部依赖，入 workspace；分层定位遵 §4.7.3——只描述盘上字节，写算分离后计算节点只依赖它即可读 PAX 文件，不背 PaxBackend 写路径依赖树）。**"从零"约束的是实现依据（只看本文本、不 import 生产代码），不是代码寿命**；spec 字节级示例直接转为单元测试（规范的可执行契约），enc/PHYS/flags 常量单源定义于此 crate，batch-1~3 在同一份代码上长大（batch-1 加写路径与 idx 对拍、batch-2/3 补编码器、§8.3 的 pax-reader 开源即本 crate）。

1. **文件级**：magic+version 分流 → version=4 按 32B 头解析 / version=5 按 40B 头解析 → seq 配对校验
2. **块级**：遍历 idx 基表条目 → 按 offset/block_len 跳块 → 读 block_len 字段 + mask 0x7FFF_FFFF 后跳过块
3. **列帧级**：逐帧读公共头 11B → 按 enc_tag 分发 → 按 flags 决定 validity 存在性 → 按帧类型走不同解析分支 → 校验 frame_len 一致性
4. **特殊帧**：
   - FSST：sym_count≤254 + len 1-8 校验 + ref_stream 逐字节解析（0x00 转义 / 0xFF null）
   - FLOAT_XOR：leading_width 全局位宽 + xorpacked 位流解析（每值 [前导零计数][meaningful 长度][meaningful bits]）
   - VECTOR：ivf 可选节按 flag 位解析 + quant 仅 f8
5. **删除合并**：读块帧 deleted 位图 + 内存层删除集 → 可见行 = ¬(位图∪内存删除)
6. **错误路径**：每步遇格式错误必须**响亮报错**（非静默跳过）

**通过标准**：上述 1~6 步每步都有**至少一个字节级示例**（手工写出每步的输入十六进制与解析结果），无歧义、无循环依赖、无跨文件数据依赖。

**v1.11 锚点 7 扩展（嵌套帧解析）**：
1. **LIST 帧**：公共头 11B → flags.bit0? → list_offsets 解析（base+deltas） → 子列帧递归解析 → zone_map（恒 0）→ 深度计数 +1，校验 ≤32
2. **STRUCT 帧**：公共头 → field_count → 字段名节逐条解析 → validity? → 子列帧递归解析 → zone_map → 深度计数 +1，校验 ≤32
3. **递归跳过**：不理解嵌套的消费者（只投影标量列），按 frame_len 一步跳过整个子树
4. **错误路径**：深度超限 32 → 响亮报错；LIST offsets 长度 ≠ data_count+1 → 报错；STRUCT 子列帧 data_count 不等 → 报错；未知 enc 13/14 → 报错

**未通过后果**：发现任何歧义或依赖，则该锚点**打回 4.x 重写**，不进入冻结。

**产出可追溯要求（v1.8 补，第九轮评审建议采纳）**：走查发现的每一项歧义/依赖，必须记录进修订记录并标注处置（当版修复 / 打回 4.x 重写 / 裁决接受），演练门的产出不可只留在对话里。

**首轮文字走查结果（v1.7 当场执行——按锚点①③⑤依赖链手工推演，代码级演练仍待 batch-1 前）**：

| 锚点 | 结果 | 发现 |
|---|---|---|
| ① 文件级 | ✅ 依赖闭环 | 抓 2 盲区：布局紧凑性未声明（已补"全文件无对齐填充"）；.pax 头无 CRC 与 idx 不对称（已裁决：接受，块级 CRC+idx 配对兜底） |
| ② 跳块 | ✅ 依赖闭环 | block_len +4 算术、bit31 mask、idx num_blocks 自包含（v1.7 修）后链路成立 |
| ③ 列帧 | ✅ 依赖闭环 | 公共头 11B → flags 分支 → validity 位置规则统一；抓 1 盲区：indexed_col_ids 值域未定义（v1.7 补 0..num_columns-1；v1.9 改闭区间 ∈ [0, num_columns-1]——现行以 v1.9 为准） |
| ④ 特殊帧 | ✅ 依赖闭环 | FSST sym_1 命名对齐索引、FLOAT_XOR validity 补齐（v1.7 修）后各帧可逐字节解析 |
| ⑤ 删除合并 | ✅ 依赖闭环 | 三层公式极性统一后语义清晰 |
| ⑥ 错误路径 | ✅ 全部响亮报错 | seq 不配对/mode 1-2/sym len 越界/单行>2GB/scale 不一致/col_id 越界均有显式报错条款 |

走查结论：**文字层依赖链全部打通，无循环、无跨文件数据依赖残留**。剩余风险 = 文字推演覆盖不到的实现层歧义（位流边界、UTF-8 截断等），由 batch-1 前的代码级演练（从零写 Rust 解析器）关闭——**那才是 §7.9 的正式验收，本轮仅为文字预演**。

**代码级演练结果（v1.12 当场执行——正式验收通过，见附录 G v1.12）**：从零解析器落地 `crates/pks-format`（零依赖、入 workspace、API 按生产读侧设计），29 测试全绿（七锚点字节级示例 + NaN roundtrip + 错误路径全覆盖 + 32 层嵌套边界 + 端到端两块两列 + idx 对拍）。

| 锚点 | 结果 | 代码级新发现（文字层 12 轮全漏） |
|---|---|---|
| ① 文件级 | ✅ | F1：预读长度不能写死 40B——v4 只有 32B 头，version 分流前只能保证 32B |
| ② 跳块/idx | ✅ | F11：idx 节顺序（参数节→**基表**→统计节头→bloom 条目）实现写反被字节级测试当场抓获；F13：Block::parse 返回值口径（块总长 vs 列帧区起点）——多块跳块错位，单块测试掩盖 |
| ③ 列帧 | ✅ | F5：offsets deltas 记法两处冲突（已统一）；F6：dict 码宽判据 off-by-one（已修） |
| ④ 特殊帧 | ✅ | F3：FSST "长度 = data_count" 与转义 2B 矛盾（已修）；F4：VECTOR quant 8B 拆分未写死（已钉死）；F8：FLOAT_XOR leading_width 值域未写死（已补）；**F10：`as f64` 数值转换 vs `f64::from_bits` 位重解释——NaN payload 全毁，NaN roundtrip 测试关闭** |
| ⑤ 删除合并 | ✅ | F2：key 集合与行号位图直接并集是错的，key→row 映射步 spec 未写明（已补） |
| ⑥ 错误路径 | ✅ | 全部响亮报错逐条测试覆盖（retired/未知 enc/矩阵拒绝/CRC/配对/UTF-8/varint 溢出） |
| ⑦ 嵌套帧 | ✅ | F12：递归 depth 参数在 parse 重入时丢失——深度上限防护失效，恶意文件可绕过（已修，parse 拆 parse_at(depth)） |

**代码级演练结论**：13 项发现（F1-F13）全部处置完毕——4 项 spec 矛盾/缺口当版修复（F3/F5/F6/F9）、4 项边界补写死（F2/F4/F8/CRC32 参数组钉死为 IEEE 802.3）、5 项实现层 bug 由测试抓获并修复（F1/F10/F11/F12/F13，含 1 项会导致数据损坏的 NaN 转换 bug）。**§7.9 正式验收通过，格式冻结。**

---

## 8. 实施路线

### 8.1 批次划分（v1.1 改名：batch-N，非格式版本号——避免与 version=5 混淆）

| 批次 | 内容 | 交付物 | 依赖 |
|---|---|---|---|
| **batch-1** | 头 40B/idx 原子对 + 行组分级 + bloom + deleted 位图 + u16 字典 + **v4 读路径删除（过渡期先保留，迁移完成即删）** | 全量迁移工具 + 120 文件全 v5 + 性能基线（SF=10 对拍更新 + SF=0.5 惯例）+ **文档回写三处**（architecture.md 存储格式节 / roadmap.md 版本行注"PAX 格式版本 5" / 本文件实测分回填，见 §7.8） | Phase A（v4 收敛） |
| **batch-2** | FLOAT_XOR + FSST | 编码 roundtrip 测试 + 压缩率对比报告 | batch-1 |
| **batch-3** | VECTOR 帧 | 向量 roundtrip 测试 + **带谓词召回率基线**（pre-filter/post-filter 两场景） | batch-2 |
| **batch-4** | **LIST + STRUCT 帧** + 稀疏主键旁车（骑 idx v4）+ region CRC（可选，按 batch-1~3 损坏定位需求决定） | 嵌套帧 roundtrip 测试 + 嵌套深度 32 边界测试 + 键样本旁车 roundtrip + **类型-编码矩阵 roundtrip**（附录 E） | batch-3 |

### 8.2 Phase A：v4 收敛手术（2026-09-19 本会话完成）

> Phase A 五步已全部落地，验收全绿。处置记录（中性陈述，防审核重复统计）：

1. **r31 覆盖集钉死矩阵跑绿** ✅：`cargo test -p pks-storage --lib r31_` 3 测全绿。
   首跑 `r31_v4_family_pins` 假红（I64/U64/Time/Timestamp 四项误配窄域数据却断言
   FIXED——窄域 FORBP 优先是 plan38 S1 设计行为），修法 = 宽域数据钉 FIXED 车道 +
   窄域补钉 FORBP 车道（8 个 FORBP 候选类型双车道全钉）。
2. **扩 v4 覆盖集** ✅：13 回退变体入帧（PHYS 12-24 与附录 C 逐一对齐）。写侧
   `typed_fixed_raw`（12 定宽）+ `typed_var_raw`（Json）；读侧 `fixed_raw_to_typed`
   + `read_v4_var_column` 对称扩臂。I4 盘上 1B i8 值流、读回重打包 I4Buffer
   （nibble 语义与 pks-common pack_i4 同源）。交付 `r31_new_variants_roundtrip`
   （13 变体写读 roundtrip，plan46 §7.3 帧布局锚定）。
3. **存量迁移** ✅：备份 `benches/tpch_data.bak/`（2.1GB）；`pax_transcode` 逐文件
   重写 32 个 v2/v3 文件（按目录惯例传 lz4/zstd 参数——**注：v4 帧列的 region 级
   压缩恒走 write_region 的 zstd L3，algo 参数对 v4 帧输出无影响，目录名的算法
   后缀自此仅是历史惯例标记**），逐文件 `pax_v2_v4_diff` 值级对拍全等后才原子
   替换。终态 120/120 全 v4。
4. **删旧** ✅（两轮：写侧 A-4 + 读侧 A-6，用户拍板"该删的删"——旧读臂不保留）：
   - 写侧（A-4）：`optimize_column_encoding`（死功能：重建 encoding 恒 Plain、编码从不
     落盘）已删；写侧回退道（legacy cv 流 + try_write_compressed + COMP_TAG 常量
     + LZ4 三死常量）已删，覆盖缺口改为**响亮报错**（新变体必须显式扩 PHYS 空间
     + 改 r31 断言，禁止静默降级）。
   - 读侧（A-6，推翻 A-4 时"保留 v2/v3 读臂"的裁决）：enc 4/5 解压臂
     （read_lz4/read_zstd_column）、ColumnParseTask 两阶段机制、parse_uncompressed
     两函数、skip 的 enc 4/5 与 legacy cv 臂全部删除，退役格式（enc 0-5）在读与
     跳帧两条入口统一响亮报错"retired format"。裁决依据：①盘上 120/120 全 v4，
     生产零暴露；②回滚语义 = git revert 代码 + 恢复备份（§8.4，磁盘格式与代码
     一起回退），当前代码无需背旧读能力；③A-4 时"迁移工具依赖"论据不成立——
     块帧层（read_pax_block_from_slice/v3，CRC 层）是现役路径且未动，工具依赖的
     是块帧层而非列帧层旧臂。
   - **v5 验证链（用户约束"数据要留着 v5 校验"的落地方案）**：ground truth =
     benches/tpch_data/ 120 个 v4 文件（从 v2/v3 值级对拍全等迁移而来）；batch-1
     验证模式 = v4 读 → 写 v5 → v5 读回 → 与 v4 读出值对拍（pax_v2_v4_diff 骨架
     改造成 pax_v4_v5_diff）。依赖项全就位：v4 读路径（enc 6-9，plan46 §4.6
     过渡期政策保留至 batch-1 迁移完成）+ 两个迁移工具（保留并重定位，
     pax_transcode 已补语义边界注释：v2 源恢复走 git revert 旧代码）。
   - 连带测试更新：A-4 轮 7 处（r31-🔴-1~7）+ A-6 轮删除 12 个死路径测试
     （r29 两臂测 / r30 三测 / guards 五测 / two_phase 两 I8 探针）、保活迁移
     3 个（r30_read_cv → r29 模块；two_phase 三测改名为 block_roundtrip 族），
     新增退役拒绝钉死测 r29_retired_enc_tags_rejected（enc 0-5/13/99 双入口
     必须报 "retired format"）。
5. **验收** ✅：cargo check --lib 零错误（pks-storage + workspace 全 lib，pks-storage
   无新增死码警告）；回归全绿——pax 域 682（A-6 后，删 12 死路径测 +1 退役钉死测）
   + lazy 28 + reopen_cycle 4 + write 族 52 + zone_map 45 + scan 94。llvm-cov 与
   文档回写三处归 batch-1 交付物（本阶段是 Phase A，格式 version 未动——仍写 4；
   v5 头 40B/idx v3 属 batch-1）。

### 8.2.1 batch-1 施工图（v1.12 只读侦察——零改动侦察产物，batch-1 新窗口直接施工）

> 现行代码 = `crates/pks-storage/src/pax_backend/utils/{pax_io,pax_stream,pax_io_column}.rs` + `columnar_store/block/mod.rs`。**施工前置约束：这些文件有同事活跃 WIP（git 脏区），batch-1 开工前必须确认其提交落地。**

| # | 侦察发现 | batch-1 施工动作 |
|---|---|---|
| 1 | v4 头 32B（`PaxFileHeader`，字段 `block_size` 单阈值 = 行数 1024，`PAX_VERSION=4`） | 新增 v5 头 40B 写臂：`block_rows`+`block_bytes` 双阈值（v4 迁移映射 rows=block_size、bytes=默认 8MB）；版本常量拆 `PAX_VERSION_V4/V5` |
| 2 | **plan33 聚类 TLV 尾段**（文件尾 `[0x01][len][key]`，头 reserved[0] 标志）——v5 头无此机制 | **已裁决（v1.13，吸收行业模式）**：尾段随 v4 终结，cluster_by 迁 EntityDef 表级承载（**EntityDef 现无此字段——batch-1 加 `#[serde(default)] pub cluster_by: Option<String>`。注意：这不是兼容层，是 serde 缺省字段标注——存量 182 个 schema json（含 4 个安全系统表）无此键，backend_impl 加载点 if-let 静默吞错，不加 default = 升级后全部表静默消失；同时暴露连带修复项：加载点静默跳过应改响亮报错或显式计数日志**）；文件级排序事实由既有 keys/zone_map/idx 键范围承载。行业对照：Iceberg 表级排序声明在 table metadata、数据文件只在 manifest 带 sort_order_id 引用（"files are the unit of sorting, not the table"）；Parquet 行组 SortingColumns 是文件级事实、表级 CLUSTER BY 在 catalog（Snowflake/Dremio）；SQLite/PG/CH 数据页零表级声明。**没有一家把聚类键塞进数据文件**。v4 读侧尾段解析保留至迁移完成，pax_transcode 迁移时转写 EntityDef |
| 3 | 现行 idx = PXI1 **v2**（28B/块基表 + PXS1 统计节 null/distinct per block per col，供 LazyPaxSource 免解压聚合） | **已裁决（v1.13，行业对照后维持）**：列统计节并入 idx v3（bloom 条目后追加，§4.4 v1.13 勘误段），LazyPaxSource 零回归；batch-1 写 idx v3 时同步实现本节。对照：Iceberg manifest 的 DataFile 携带 per-file 列统计（value_counts/null_value_counts/lower/upper bounds）做"planning without opening data files"——PKS idx 列统计节与之同构；Parquet 统计在数据文件 footer 无旁车（单文件场景 footer 一次 seek 足够）。PKS 多文件物化 + 规划期跨文件聚合 → 旁车模式正确。与 zone_map 的关系 = 同一写时事实的两个投影（扫描期 vs 规划期），非 DV 式第二真相源（§4.4 布局注 ①③） |
| 4 | `PaxStreamTableWriter` 流式写（push_row 攒满落块、num_blocks 预计算、`next_offset` 记账） | v5 化：头 40B + idx v3（含列统计节）同步记账；seq 从表级计数器出 |
| 5 | PHYS 常量在 pax_io.rs 与 pks-format/constants.rs **双份同值定义** | 挂靠常量单源：pks-storage 改 import pks-format（去重复定义）；v4 帧 region 封装（is_comp 三元组）读侧保留至迁移完成 |
| 6 | 值级对拍骨架 = `examples/pax_transcode.rs`（v2→v4 已用过，同事 WIP 脏区） | 改造 `pax_v4_v5_diff`：v4 读（现行 pks-storage）→ v5 写（pks-format 常量）→ v5 读回（**crates/pks-format 参考读侧**）→ 三方值对拍 |
| 7 | `BLOCK_SIZE=1024`（columnar_store/block/mod.rs），spec 默认 8192 | 头字段化后按表配置出（嵌入式可继续 1024，tpch 物化 122880 现状对齐 §4.1.1） |

**验收锚（§8.1 batch-1 交付物）**：120 文件全 v5（tpch 目录）+ `pax_v4_v5_diff` 全等 + pks-format 参考读侧可独立读完 120 文件（**格式冻结的可执行证明**）+ idx v3 列统计节与 v2 PXS1 值级对拍（null/distinct 全等，LazyPaxSource 零回归证明）+ 性能基线 + 文档回写三处（architecture.md 存储格式节 / roadmap.md 版本行注 / 本文件实测分）。

**执行进度（batch-4 收官，2026-09-20）**：LIST/STRUCT（enc 13/14）全链路 + bloom 读侧消费链闭合 + 类型-编码矩阵 roundtrip（附录 E 验收）全绿。嵌套内存类型链先行（ColumnValue/TypedColumn List/Struct 两变体，12 文件穷尽面）+ 帧写读（offset 模型/字段名节自描述/深度 32 上限/§7.7 四类注入用例）；bloom 侦察实证写侧实生成早已就位而读侧零消费——补 read_pax_idx_blooms + LazyPaxSource.bloom_prunable_blocks 点查剪枝（无假阴性契约 + v1 降级）；矩阵对拍抓 2 个真违约：DEC128×fixed/forbp scale 前置帧自描述缺失（fixed/forbp/参考读侧三处同步修，v1.13 随批勘误回写 §4.3 表）+ POINT/RECT zone_map 附录 D 恒 0 写侧未强制。超车项裁决（§227 判据）：稀疏主键旁车**不做**（bloom 链路已闭合点查剪枝，idx v3 键区间+bloom 双层足够；后续点查实测不达标再立项）；region CRC **不做**（batch-1~4 无损坏定位需求实证，块级 CRC 已覆盖）。enc 6..=14 全就位——**v5 帧族完整收官**。

**执行进度（batch-3 收官，2026-09-20）**：VECTOR 帧（enc 12）全链路入库——内存类型链两层先行（CompactValue::Vector/FieldType::Vector/ColumnValue::Vector/TypedColumn::Vector，9 crate 穷尽面收敛）+ 帧写读（f32 平铺首版，null 行占位零填充与参考读侧定长切片口径对齐，phys 恒 0=F9，f16/f8 读臂响亮报错未实现，IVF bit1 跳过语义预留）+ 带谓词召回基线（pre/post-filter 两场景，brute-force 真值对拍 1.0 锚——为 f16/f8 量化与 IVF 后续增量提供对照）。对拍抓到 1 个语义分歧（null 行 payload 占位）。enc 6..=12 全就位；LIST/STRUCT（13/14）+ 稀疏主键旁车排 batch-4。

**执行进度（batch-2 收官，2026-09-20）**：FLOAT_XOR（enc 10）与 FSST（enc 11）写读全链路入库（pax-storage 写侧 + 读臂 + pks-format 参考读侧三方对拍绿）。车道选择顺序实现裁决：**forbp → FLOAT_XOR → fixed → FSST → dict → var**（FSST 先于 dict：码本 u8 计数比 dict u32 天然小 3B + 引用流同宽，短串 ≤8B 场景恒优；dict 保留给 >8B 长串）。跨实现对拍修 3 个真 bug（BitWriter 缓冲溢出 / F32 帧 32 位域口径 / 6 位 mlen 装不下 ml=64）+ 参考读侧 F32 XOR 域修复。enc 6..=11 全就位，VECTOR（12）/嵌套（13/14）排 batch-3/4。v4 读臂已删（§4.6 迁移完成即删，6969b8b1）。

**执行进度（v1.13）**：v5 写读全链路入库（pax_io_v5 + flush/load 分流 + PaxTable.seq）；idx v3 写臂 + pax_stream 流式物化 v5 + LazyPaxSource v5 适配（1238 测绿）；跨 crate 对拍绿（pks-storage 写 → pks-format 独立解析，10000 行×4 列值级全对含 NaN payload 逐位）——对拍首跑抓到附录 E DEC128×forbp 漏标（v1.13 勘误，plan38 S1 实测收益背书）；迁移对拍工具 `pax_v4_v5_diff`（两遍流式，内存界=单块，幂等）落地，连带实证 v4 dict 读侧 distinct=0 过度校验（全 null 列合法态，已修）；0/0_zstd 目录 16 文件迁移成功，**全量 120 文件迁移进行中**（后台，两遍流式对拍每文件）。尾项：bloom 位图实生成（bloom 构建器，条目布局已就绪恒 absent）/ 120 文件终验 / 性能基线。

**执行进度（batch-4c-3 兼容性闭环，2026-09-20）**：矩阵对拍遗留的 DEC128 scale 事故闭环（v1.14 修订记录全文）——120 存量迁移文件恢复可读（24 文件结构终验 + lineitem SUM(l_quantity) 值级 probe 双绿），pks-format 消歧契约测试 2 例入库（lib 9 + spec_drill 27 全绿）。

**执行进度（batch-4c-4：SF=10 首跑 + bloom 缺口修复，2026-09-20）**：SF=10 三方对拍首跑（[tpch_v5_sf10_20260920.md]）——v5 2021ms / 地板 983ms / DuckDB 419ms，vs v4 基线（1413ms/683.8ms）**双回归：耗时 1.4~1.7x、体积 1.77x（Q6 纯扫描锚 2.4~3.1x）**。定性：非实现 bug（对拍全绿值级无损），是冻结 spec 裁掉 region zstd 第二层（帧布局'数据裸'）的 design bet 被 §227 实测否定——TPC-H 高熵字符串列 enc 车道单层补不回 zstd 压缩比。'region zstd 双层'（§220 路径二）从可选超车项升格为必做回归项，格式演进待拍板（§4.7.1 通道）。附带：点查裁决探针实证迁移工具 idx bloom 条目恒 absent（5860 块 0 在位，与 pax_stream 物化路径不同构）——Pass 1 实生成位图（keys 在手零额外 IO）+ PKS_REBUILD_IDX_BLOOM=1 重扫模式修复，SF=10 目录 8 文件补齐。§227 稀疏主键判据实测闭环：无缝行号键域区间剪枝 60,314 QPS 远超门槛，**维持不做**；bloom 真实价值域 = overlaps 块与稀疏/复合键。次级观察：bloom_prunable_blocks 全集 Vec 物化开销（API 改进项，非阻塞）。

### 8.3 开源 checklist（格式冻结时触发）

- [ ] 迁移工具公开源码
- [ ] 格式版本声明（开源 = 冻结）
- [ ] deprecation 政策文档
- [ ] Parquet 导出桥接口稳定
- [ ] 性能基线文档
- [ ] **v1.11 新增**：PksTableProvider（DataFusion 数据源）接口稳定化、文档化——**PKS 生态互操作的核心资产**，不只是一等公民
- [ ] **v1.11 新增**：pax-reader（§7.9 代码级从零解析器的产出）开源，作为**参考读侧实现 + fuzzing 载体 + 活格式文档**
- [ ] **v1.11 新增**：plan54 类型系统规格立项（边界声明已在 §4.7.3）

### 8.4 回滚预案（v1.1 对齐零包袱政策）

- **单文件损坏**：从备份 + WAL replay 恢复
- **格式不兼容**：回滚 = 恢复迁移前备份目录（tpch_data.bak/ 等），**不提供 v5→v4 格式降级写路径**（零包袱 = 不维护旧写路径）
- **性能回退**：git revert v5 提交 + 从备份恢复数据文件；磁盘格式与代码版本一起回退

---

## 附录 A：字段速查（v1.3 重写——v1.1 扩 40B 头后未同步，曾与 4.1 矛盾）

| 字段 | 位置 | 类型 | 说明 |
|---|---|---|---|
| magic | 文件头 0-3 | [u8;4] | `b"PAX1"` |
| version | 文件头 4-7 | u32 | 5 = v5 |
| num_blocks | 文件头 8-11 | u32 | 块数 |
| num_columns | 文件头 12-15 | u32 | 列数 |
| block_rows | 文件头 16-19 | u32 | 行组行数阈值 |
| block_bytes | 文件头 20-23 | u32 | 行组字节阈值（压缩前口径） |
| reserved | 文件头 24-27 | u32 | 对齐保留（v6 用） |
| seq_low | 文件头 28-31 | u32 | 原子性 seq 低 32 位 |
| seq_high | 文件头 32-35 | u32 | 原子性 seq 高 32 位（v5 恒 0，v6 启用） |
| flags | 文件头 36-37 | u16 | 保留（v1.4 清零：bloom 由 idx 统计节 mode 自描述，不从文件头越权；向量索引由列帧头 flags.bit1 控制） |
| reserved | 文件头 38-39 | u16 | 扩展保留 |
| 列名节 | 头后 | `[len:u32][utf8]×num_columns` | 列序契约（4.1.2） |
| block_len | 块帧 +4 | u32 | 块自描述总长（含自身至块尾） |
| enc_tag | 列帧头 +0 | u8 | 见附录 B |
| frame_len | 列帧头 +5 | u32 | 帧自描述总长（含公共头 11B） |
| phys | 列帧头 +9 | u8 | 见附录 C |
| seq | idx 头 +8 | u64 | 与 .pax seq_low/high 拼 u64 全等比较 |
| stats_mode | idx 头 +16 | u8 | 0=无, 3=bloom（v1.7 补录——v1.6 入头后附录未同步） |
| reserved | idx 头 +17 | 3B | 保留 |
| num_blocks | idx 头 +20 | u32 | 基表条目数（v1.7 入头，idx 自包含；与 .pax 头配对校验） |
| header_crc32 | idx 头 +24 | u32 | 覆盖前 24B，自身不参与 |
| **字节序** | 全格式 | - | **统一小端 LE**（4.3.0b 声明） |

## 附录 B：enc_tag 空间

```
0-3   : v1-v3 老格式（已废弃）
4-5   : 压缩列（已废弃，region 级 zstd 替代）
6     : v4-fixed
7     : v4-var
8     : forbp
9     : dict
10    : FLOAT_XOR
11    : FSST
12    : VECTOR
13    : LIST（v1.11 挂载，§4.3.4）
14    : STRUCT（v1.11 挂载，§4.3.5）
15+   : 保留（冻结后挂载走 §4.7.2 政策）
```

## 附录 C：PHYS 物理类型空间（v1.1 新增——Phase A 扩容后全集，冻结必档）

| PHYS | 类型 | 宽度 | 车道 |
|---|---|---|---|
| 0 | I64 | 8 | 定宽 |
| 1 | F64 | 8 | 定宽/FLOAT_XOR |
| 2 | I32 | 4 | 定宽 |
| 3 | U64 | 8 | 定宽 |
| 4 | U32 | 4 | 定宽 |
| 5 | DATE | 4 | 定宽 |
| 6 | TIME | 8 | 定宽 |
| 7 | TIMESTAMP | 8 | 定宽（**v1.11 补：存储口径 = UTC 微秒 i64（UTC 唯一存储口径，无本地时区入盘）；时区解释/显示/转换语义归 plan54，格式层不存时区**） |
| 8 | BOOL | 1 | 定宽 |
| 9 | DEC128 | 16 | 定宽（v1.4 写死布局：数据区 = `[scale: u8][value × n: 16B]`——每帧一个 scale 前置于整个数据区，非每值重复；scale 不参与 zone_map（zone_map 只存原始 16B 位模式的 min/max）；**v1.6 补：同列所有块 scale 必须一致（建表时定死），读侧遇同列不同 scale 响亮报错——否则跨块 zone_map 位模式比较无意义。v1.3 修正——原"从 schema 回填"违反帧自描述原则；v1.11 补：scale 值域 0~38（DEC128 有效十进制位上限 38，i128 满精度），越界写侧报错；溢出/舍入语义归 plan54**） |
| 10 | STR | var | 变长/字典/FSST |
| 11 | BYTES | var | 变长 |
| 12 | I4 | 1 | 定宽（-8..7 恰好 i8 存储） |
| 13 | I8 | 1 | 定宽 |
| 14 | I16 | 2 | 定宽 |
| 15 | U8 | 1 | 定宽 |
| 16 | U16 | 2 | 定宽 |
| 17 | F32 | 4 | 定宽/FLOAT_XOR |
| 18 | UUID | 16 | 定宽 |
| 19 | IPv4 | 4 | 定宽 |
| 20 | IPv6 | 16 | 定宽 |
| 21 | MAC | 8 | 定宽 |
| 22 | POINT | 16 | 定宽（[f64;2] 平铺） |
| 23 | RECT | 32 | 定宽（[f64;4] 平铺） |
| 24 | JSON | var | 变长 |
| 25 | NESTED | var | 嵌套容器（v1.11 新增——**仅与 enc 13/14 配对出现**；本身不承载叶子值，结构由 enc 定义；enc 6-12 遇 phys=25 为非法组合，读侧响亮报错，见附录 E） |
| 26+ | 保留 | - | 冻结后挂载走 §4.7.2 政策；VECTOR 走 enc12 帧（dim/scalar 在帧内声明） |

> PHYS 12-24 为 Phase A 扩覆盖集产物（原 13 个回退道变体全部入帧）；编号一旦冻结不可复用。PHYS 25 为 v1.11 嵌套容器引入。

## 附录 D：排序序与哈希输入口径（v1.11 新增——盘上比较语义，冻结义务）

> **为什么进 plan46**：zone_map min/max 与 keys 剪枝的正确性、bloom“同数据+同 seed→同位图”承诺（§4.4），都依赖跨实现一致的比较/哈希口径。口径错了，另一个实现读同一文件会得出不同剪枝结果——这是格式正确性，不是查询语义（查询层的 collation/等值比较归 plan54）。

### D.1 排序序（zone_map 与 keys 比较的唯一口径）

| PHYS | 排序序 | 说明 |
|---|---|---|
| I64/I32/I16/I8/I4 | 有符号数值序 | 标准补码比较 |
| U64/U32/U16/U8 | 无符号数值序 | 标准比较 |
| F32/F64 | **IEEE 位模式无符号序**（zone_map 存储口径，§4.3.0b 已定） | 查询语义序（NaN/-0 处理）归 plan54 |
| BOOL | false < true | 单字节比较 |
| DATE/TIME/TIMESTAMP | 数值序（UTC 微秒，附录 C PHYS 7） | - |
| DEC128 | **原始 128 位位模式序**（scale 不参与比较，v1.6 已定） | 同列 scale 恒等（建表死），位模式序 = 数值序 |
| STR/BYTES/JSON | **字节序列字典序（byte-wise，无 collation）** | zone_map 截断 16B（§4.3.0b）；**collation 排序是查询层概念，不进盘上 min/max**——collation 查询用 zone_map 时按“byte-wise min/max ⊆ collation 序”做保守剪枝（可能多扫不算错，plan30 语义） |
| UUID/IPv4/IPv6/MAC | 字节序（大端网络序解读为无符号整数比较） | 定宽字节比较 |
| POINT/RECT | 不参与排序/zone_map（恒 has_stats=0） | 空间类型无全序 |
| VECTOR | 不参与排序/zone_map（恒 has_stats=0） | 向量无全序 |
| NESTED (25) | 不参与排序/zone_map（恒 has_stats=0） | 嵌套无全序 |

### D.2 bloom 哈希输入口径（跨实现同位图承诺的输入侧）

§4.4 bloom 参数节已定 hash_seed/algo（SipHash-1-3 双哈希）；本节钉死**进哈希的字节**。**v1.13 钉死哈希计算细节（batch-1 实现口径，spec 原文未定义处）**：
- **seed→key 映射**：h1 = SipHash-1-3(k0=seed, k1=0)、h2 = SipHash-1-3(k0=!seed, k1=0xFFFF_FFFF_FFFF_FFFF)
- **双哈希组合**：Kirsch-Mitzenmacher 双模拟，位索引 i_k = (h1 + k·h2) mod total_bits（k ∈ 0..7）
- **hash 函数个数 k = 7**（ln2 × bits_per_key=10 ≈ 6.93 取整；原文未写死）
- **位序**：位图 LSB-first（全格式口径）；total_bits = bitmap_len × 8
- 对拍锚：SipHash-1-3 实现与 Rust std DefaultHasher（同算法 key=0）交叉验证（8 组向量含空串/整块/全字节域）

| PHYS | 哈希输入字节 | 说明 |
|---|---|---|
| 定宽类（I64…MAC/DEC128/UUID） | **帧内存储字节原样**（LE 定宽；DEC128 含 16B 位模式不含 scale） | 零规范化成本 |
| F32/F64 | IEEE 位模式 4/8B；**NaN 统一规范化为 quiet NaN 位模式（0x7FF8…）再入哈希**；**-0.0 与 +0.0 保持原位模式（不合并）** | NaN payload 多样性会导致同值不同位模式漏 bloom——规范化堵这个洞；-0/+0 合并与否归 plan54 相等性，盘上不合并 |
| STR/BYTES/JSON | 原始字节（STR 不含长度前缀，按 offsets 切出的值字节） | 无 collation、无归一化 |
| POINT/RECT/VECTOR/NESTED | **禁止入 bloom**（§4.4 已定，附录 E 互相印证） | - |

## 附录 E：类型-编码适配矩阵（v1.11 新增——非法组合 = 格式错误）

> 读侧遇非法组合响亮报错；写侧按本矩阵选择编码（自适应编码器在合法集内选）。**“—” = 非法组合。**

| PHYS \ enc | 6 fixed | 7 var | 8 forbp | 9 dict | 10 FLOAT_XOR | 11 FSST | 12 VECTOR | 13 LIST | 14 STRUCT |
|---|---|---|---|---|---|---|---|---|---|
| I4/I8/I16/I32/I64/U8/U16/U32/U64 | ✅ | — | ✅ | ✅ | — | — | — | — | — |
| F32/F64 | ✅ | — | — | ✅ | ✅ | — | — | — | — |
| BOOL | ✅ | — | ✅ | ✅ | — | — | — | — | — |
| DATE/TIME/TIMESTAMP | ✅ | — | ✅ | ✅ | — | — | — | — | — |
| DEC128 | ✅ | — | ✅（v1.13） | ✅ | — | — | — | — | — |
| STR | — | ✅ | — | ✅ | — | ✅ | — | — | — |
| BYTES | — | ✅ | — | ✅ | — | — | — | — | — |
| UUID/IPv4/IPv6/MAC | ✅ | — | ✅ | ✅ | — | — | — | — | — |
| POINT/RECT | ✅ | — | — | ✅ | — | — | — | — | — |
| JSON | — | ✅ | — | ✅ | — | — | — | — | — |
| VECTOR (enc12 帧内声明) | — | — | — | — | — | — | ✅ | — | — |
| NESTED (25) | — | — | — | — | — | — | — | ✅ | ✅ |

> 关键裁决：**FLOAT_XOR 只收 F32/F64**（forbp 不收浮点——bit-packing 对 IEEE 位模式无意义）；**DEC128×forbp v1.13 放开**（原矩阵漏标——plan38 S1 实测收益锚：TPC-H Decimal(15,2) 实际值域 unscaled ≤1000 即 ≤10bit，16B→≤2B，Q1 解压成本 84% 为大头；跨 crate 对拍首跑抓到矩阵与现网实现冲突，以实测为准，v1.13 勘误）；**FSST 只收 STR**（符号表语义只对 UTF-8 文本）；**VECTOR/NESTED 与其他 enc 互斥**（容器帧独占）；POINT/RECT 定宽平铺可 forbp（每 f64 分量不能独立 bit-pack，但整 16B/32B 可视为 u128/u256 定宽参与——**裁决：不做，POINT/RECT 只走 fixed/dict**，空间类型 forbp 收益场景未证实，超车项纪律：实测说话再扩）。

## 附录 F：PHYS→Arrow/Parquet 映射（v1.11 新增——导出桥交付物）

> §4.5 导出桥与 PksTableProvider（DataFusion 数据源）共用的映射表；防实现漂移的锚。**Parquet 经 Arrow→Parquet（arrow-rs）落地，本表只钉 Arrow 侧。**

| PHYS | Arrow 类型 | Parquet 表达（经 arrow-rs） | 备注 |
|---|---|---|---|
| I4..U64 (2,4,12-16,3,0) | Int8/16/32/64（对应宽度，有/无符号） | INT32/INT64/FIXED_LEN_BYTE_ARRAY(窄宽) | Arrow 无 Int4——I4 提升为 Int8 |
| F32/F64 | Float/Double | FLOAT/DOUBLE | - |
| BOOL | Boolean | BOOLEAN | - |
| DATE | Date32 | DATE | - |
| TIME | Time64(µs) | TIME（µs） | - |
| TIMESTAMP | Timestamp(Microsecond, **UTC**) | TIMESTAMP(MICROS, isAdjustedToUTC=true) | 附录 C PHYS 7 口径 |
| DEC128 | Decimal128(scale) | DECIMAL(38, scale) | scale 帧内自带 |
| STR | Utf8 | BYTE_ARRAY(STRING) | - |
| BYTES | Binary | BYTE_ARRAY | - |
| UUID | FixedSizeBinary(16) | FIXED_LEN_BYTE_ARRAY(16) | - |
| IPv4/IPv6/MAC | FixedSizeBinary(4/16/8) | FIXED_LEN_BYTE_ARRAY | 语义标注在 schema metadata |
| POINT | FixedSizeList<Float64>(2) | 无原生 → FIXED_LEN_BYTE_ARRAY(16) | 导出降级为二进制，metadata 标注 |
| RECT | FixedSizeList<Float64>(4) | 无原生 → FIXED_LEN_BYTE_ARRAY(32) | 同上 |
| JSON | Utf8（JSON 文本） | BYTE_ARRAY(STRING) | Parquet 无 JSON 逻辑类型，文本承载 |
| VECTOR | FixedSizeList<f32>（f8 先反量化） | 无原生 → FIXED_LEN_BYTE_ARRAY | §4.5 已定 |
| NESTED-13 LIST | List | LIST | offset 1:1 |
| NESTED-14 STRUCT | Struct | 无 group 映射 → 递归展开 | §4.5 已定；Parquet group 天然对应 |

---

*文档版本：v1.14*  
*创建日期：2026-09-19*  
*评审状态：**冻结（v1.12）+ 封卷勘误（v1.13：idx v3 列统计节 + 聚类尾段裁决）+ 读侧消歧（v1.14：DEC128 存量工件兼容，格式布局零变更）**——§7.9 代码级从零解析器演练通过（crates/pks-format，29 测试全绿，13 项发现全处置）*  
*当前会话状态：Phase A 完成（120/120 全 v4）；§7.9 正式验收通过；batch-1 施工图 §8.2.1 拍板项清零*  
*实施批次：batch-1 待同事 pks-storage WIP 提交落地后启动（读 v5 写 v5 对拍 + 全量迁移 + 文档回写三处）；嵌套帧实现排 batch-4（§8.1）*  

---

## 附录 G：修订记录

### v1.15（2026-09-25，BATCH-46 勘误——嵌套帧引擎侧实态修正，非格式演进）

**勘误对象**：BATCH-49a 盘点（2026-09-25 头注）称"引擎侧 `pax_io_v5.rs` 读臂/写臂对 enc 13/14 零消费（grep 实证），该集成待该文件 WIP 窗口"——**两处均不实**。

**实态**：commit `d5ff0c68`（2026-09-20 11:19，batch-4b，早于该盘点五天）已落地引擎侧 LIST(enc 13)/STRUCT(enc 14) 写读全链路：写臂 Arrow offset 模型（offsets base u32 + varint 差分、STRUCT 字段名节、`nested_depth` >32 整体拒绝不产半截帧）、读臂完整行重建（null 行空数组、子帧 data_count=offsets[n] 校验、STRUCT 字段名唯一/子帧恒等校验）、`nested_frame_tests` 6 测（roundtrip 三态/二层嵌套 List<List>/字段名保真/深度 33 拒 32 过/§7.7 注入）。嵌套帧 zone_map 恒 has_stats=0（写侧强制丢弃通用产物，对拍实证 phys 25 误入 z16_to_cv 炸 unknown phys）。

**假阴性根因**：`pax_io_v5.rs` 含 UTF-8 中文注释，git-bash grep 判其为二进制文件，无 `-a` 时静默返回零匹配——盘点所依"grep 实证"实为工具行为，非代码现状。防御：对该文件 grep 必带 `-a`；"两段 grep 全 0"先抽已知样本（如 `ENC_V5_VECTOR`）验证再下结论（AGENTS 跨仓库经验条目实录）。

**影响面**：roadmap 遗留给排期第 ③ 项（"plan46 嵌套帧引擎侧集成，待 WIP 窗口"）随本勘误**结案**；BATCH-45.md:13 ③ 同口径修正。§8.1 batch-4 的其余项（稀疏主键旁车、region CRC、附录 E 类型-编码矩阵 roundtrip）**不在本勘误范围**，待核验后另行登记。双读侧（pks-format 参考实现 vs 引擎实现）对拍属后续增量，非缺口。

### v1.14（2026-09-20，batch-4c-3——DEC128 scale 前置新旧格式歧义消解：兼容性事故闭环）

**事故定性**：batch-4c-2 修复 DEC128 scale 帧自描述缺失时（矩阵对拍发现，v1.13 随批勘误），新读臂按附录 C #9 v1.4 写死布局（数据区前置 `[scale u8]`）无条件消费 scale 字节——但 **batch-1~4c-1 期间写侧产出的 120 个迁移 v5 文件全部无 scale 前置**（迁移工具从 v3/v4 直转时未按 v1.4 布局加 scale = 写侧违反已冻结规则的批量违规工件）。后果双重：pks-storage 读臂多吃 1B → 位流错位 → "v5 zone_map 41B truncated" 硬失败（lazy 扫描实证）；pks-format 参考读侧更隐蔽——zm 不参与其解析，值流整体错位 1B 仍界内通过 = **静默错值**。迁移工具幂等（"已是 v5 跳过"）无法自愈。

**修复（读侧消歧，spec 布局零变更）**：DEC128×fixed/forbp 读侧四处（pks-storage `read_column_block_v5_from_slice` 两分支 + pks-format `decode_fixed`/`decode_forbp`）改 **flen 字节账目消歧**——新旧两解释的帧尾 zone_map 尺寸恰差 1，而 zm 合法尺寸集 {1,41} 无相邻对 → 至多一个合法，**歧义可证唯一**。判定 legacy（无 scale）帧：帧内 scale 落 0，由既有 P2x 链路从 schema 回填权威（与 v4 读臂同语义）；新格式帧按 scale 前置消费；双解释均不合法 → 响亮报错（帧损坏防护）。

**验证**：① 24 文件生产结构终验复跑绿（pax_v5_migrated_verify）；② 值级证据——lazy probe 对实证事故文件（benches/tpch_data/0/lineitem.pax，286088B，flen 账目字节级吻合无 scale 解释）跑 `SUM(l_quantity) GROUP BY l_returnflag` 正常返回（修复前同查询硬失败；若位流仍错位，SUM 必产出天文数字级垃圾）；③ pks-format 全测试绿（lib 9 + spec_drill 27，含新增 2 例消歧契约测试：legacy/新格式双解释 + 帧损坏报错路径）。

**语义边界**：不构成格式演进——spec 布局保持 v1.4 写死的 scale 前置；消歧是读侧对存量违规工件的迁移期兼容，新写侧恒产 scale 前置、新文件不受影响。遗留运维项：120 文件重物化消除 legacy 形态（非阻塞）。

### v1.13（2026-09-19，batch-1 拍板项裁决——冻结封卷勘误窗口，idx v3 零落盘文件零实现，不构成格式演进）

**勘误窗口合法性**：v1.12 冻结的语义 = 格式承诺给外部消费者。idx v3 与 v5 写侧当时**零实现、零落盘文件、未开源**——写盘前修正属封卷勘误；batch-1 落盘后再变才是真版本演进。用户拍板授权："冻结声明晚没事，只要有性能提升就好"。

**裁决 1（拍板项：聚类 TLV 尾段）——吸收行业模式，尾段随 v4 终结，cluster_by 迁 EntityDef 表级承载**：

| 系统 | 表级排序/聚类声明在哪 | 数据文件里有什么 |
|---|---|---|
| Apache Iceberg | table metadata（sort-orders 全量 + default-sort-order-id） | manifest entry 仅带 `sort_order_id` **引用**——"files are the unit of sorting, not the table" |
| Parquet（+Snowflake/Dremio 生态） | catalog 层（CLUSTER BY/SORTED BY） | 行组 footer `SortingColumns` = **文件级事实**（该行组实际排序），非表级声明 |
| SQLite / PostgreSQL / ClickHouse | sqlite_master / pg_class / metadata | 数据页/数据文件**零表级声明** |

**没有一家把聚类键塞进数据文件**。PKS 映射：EntityDef = table metadata 角色；文件级排序事实已由 keys + zone_map + idx 键范围承载（功能强于 Parquet 的 ID 引用——PKS 存显式键值）。实测依据：cluster_by 读侧零消费（pax_io_column/pax_lazy 均不读），写侧消费点（rotation/recluster）可从 EntityDef 取键。落地：EntityDef 加 `#[serde(default)] pub cluster_by: Option<String>`（旧定义反序列化兼容）；v4 读侧尾段解析保留至迁移完成；pax_transcode 迁移时尾段 → EntityDef 转写。

**裁决 2（拍板项：idx v3 统计延续）——列统计节并入 idx v3**（§4.4 布局已扩）：bloom 条目后追加 `[stat_cols: u32][每列 × num_blocks × [null_count: u32][distinct_count: u32]]`，stats_mode=3 语义扩为 bloom+列统计。LazyPaxSource 免解压聚合零回归（plan44 W1 的 Q2/Q19 15~25ms 优化保留）；u64→u32 收缩无损（distinct ≤ 块行数 ≤ u32 上限）。**行业对照后维持并精确化**：① Iceberg manifest 的 DataFile 携带 per-file 列统计（value_counts/null_value_counts/lower/upper bounds）实现"planning without opening data files"——idx 列统计节与之同构；Parquet 统计在数据文件 footer（Statistics struct）且 distinct_count 实践中通常 unset——PKS 多文件物化场景旁车正确，distinct 保持写时精确实算。② 与 zone_map 的关系 = 同一写时事实的两个投影（zone_map 服务扫描期帧内剪枝、本节服务规划期跨文件聚合），非 §4.4.1 砍 DV 时那种可变状态第二真相源——不可变派生统计两处同写无一致性风险，compaction 同步义务已由 §4.4.1 覆盖。③ 全列覆盖（含嵌套/向量列的 null_count；嵌套 distinct = 行级值 distinct），补上嵌套列规划期统计空缺。

**版本状态**：冻结保持（v1.13 为勘误，非演进）；batch-1 施工图两处待拍板项清零，开工条件仅剩"同事 pks-storage WIP 提交落地"。

### v1.12（2026-09-19，§7.9 代码级从零解析器演练——正式验收通过，格式冻结）

**演练载体**：`crates/pks-format`（独立生产 crate，零外部依赖，入 workspace）。从零实现——只依据本文本、不 import 生产代码；按"一份资产两用"拍板（§7.9 措辞已修订）保留为生产读侧骨架：API 按生产设计（PaxFile/Block/ColumnFrame 分层），spec 字节级示例全部转为单元测试（规范的可执行契约），enc/PHYS/flags 常量单源。**29 测试全绿**：锚点①~⑦字节级示例、FLOAT_XOR NaN payload roundtrip（位级）、FSST 转义流、VECTOR+ivf、32 层嵌套边界、错误路径逐条断言错误变体、端到端两块两列 + idx 基表对拍。

**演练产出 13 项发现（F1-F13），全部处置**（产出可追溯要求 §7.9 v1.8 条款兑现）：

| # | 锚点 | 发现 | 处置 |
|---|---|---|---|
| F1 | ① | 预读长度写死 40B 会误拒合法 v4 文件（version 分流前只能保证 32B） | §4.1 补"头预读规则"；实现按 32B→分流→扩读 |
| F2 | ⑤ | 三层删除合并把 key 集合与行号位图直接并集——key→row 映射步未写明 | §4.4.1 补"行号对齐前提" |
| F3 | ④ | FSST "ref_stream 长度 = data_count" 与 0x00 转义后跟原文字节矛盾（转义值占 2B，流变长） | **当版修复** §4.3.2：字节数 = data_count + 转义数，读侧按值数消费 |
| F4 | ④ | VECTOR quant 8B/dim 内部拆分未写死 | **当版修复** §4.3.3：[scale:f32][zero_point:f32] 交替 |
| F5 | ③ | §4.3.0b offsets "deltas × (n-1)" 与 §4.3.4 "× n" 记法冲突 | **当版修复**：统一 deltas = data_count、共 n+1 个 offset |
| F6 | ③ | dict 码宽判据 off-by-one（distinct=256 码 256 装不进 u8） | **当版修复** §4.3.0b：≤255→u8 / ≤65535→u16 |
| F7 | ② | （并入 F13）块帧 CRC/跳块口径实现陷阱 | 见 F13 |
| F8 | ④ | FLOAT_XOR leading_width 值域未写死（f64 ≤63/f32 ≤31，=0 仅单值帧） | **当版修复** §4.3.1 补值域 |
| F9 | ③ | VECTOR 帧 phys 字段值未定义（附录 C 无 VECTOR PHYS） | **当版修复** §4.3.3：phys 恒 0 占位，读侧不校验 |
| F10 | ④ | CRC32 变体未指定——跨实现可能算出不同 CRC 互相拒收 | **当版修复** §4.2：钉死 IEEE 802.3（poly 0xEDB88320 reflected，检验向量 0xCBF43926） |
| F11 | ④ | **实现层真 bug**：NaN roundtrip 抓获 `as f64` 数值转换 vs `from_bits` 位重解释——payload 全毁 | 测试关闭；§4.3.2 补实现侧警告 |
| F12 | ② | **实现层真 bug**：idx 节顺序写反（统计节头插在基表前）——字节级测试当场抓获 | 测试关闭 |
| F13 | ②⑦ | **实现层真 bug ×3**：递归 depth 参数重入丢失（深度上限可被恶意文件绕过）；Block::parse 返回值口径错（多块跳块错位，单块测试掩盖）；列帧区未截止块尾 | 测试关闭 |

**演练方法论结论**：12 轮文字评审抓不到的 4 类问题（位重解释、节顺序、递归状态丢失、多块跳位）在代码级全部现形——**"文字打补丁边际收益为负"的最终解药就是这一步**。问题构成：spec 层 8 项（矛盾 4 + 边界 4）全部当版修复，实现层 5 项全部由测试关闭，无一项打回 4.x 重写、无一项遗留。

**版本状态变更**：**格式冻结（v5 spec v1.12）**。§8.3 开源 checklist 的 pax-reader 条目 = crates/pks-format（冻结时开源）。batch-1 解除阻塞，可启动。

### v1.11（2026-09-19，重开封卷——嵌套原生支持 + 冻结后演进政策 + region CRC 位预留 + 类型系统边界声明）

**本版交付**：nested 原生支持不是意图占位，而是完整帧级设计 + 格式边界声明 + 类型系统分层决策。

**核心新增（6 项）**：
1. **enc 13/14 嵌套帧**：LIST（offset 模型）+ STRUCT（帧内自描述）详细逐字节布局（§4.3.4/§4.3.5），递归深度 32 上限 + frame_len 可跳过（不理解嵌套的消费者可整帧跨过）
2. **flags bit2 预留 region CRC**：节布局写入但实现排 batch-4+（§4.3.6）
3. **冻结后演进政策成文化**（§4.7）：enc 挂载规则（读侧遇未知 enc 响亮报错 + 写侧默认关闭 + 帧自描述不变式）+ idx 独立演进 + 格式边界声明（plan46 只管盘上字节，进程内语义归 plan54）
4. **附录 D 新增**：排序序与 bloom 哈希输入口径（zone_map/keys/bloom 的比较/哈希语义统一钉死）
5. **附录 E 新增**：类型-编码适配矩阵（非法组合读侧报错，写侧只能选合法组合）
6. **附录 F 新增**：PHYS→Arrow/Parquet 映射表（导出桥 + DataFusion Provider 共用锚）
7. **batch-4 立项**：嵌套帧实现 + 稀疏主键旁车 + 类型-编码矩阵 roundtrip（§8.1）
8. **plan54 立项**：类型系统规格承接机制层（NULL 语义/collation/转换矩阵/PHYS→SQL 映射等），§8.3 checklist 已列入

**评分影响**：完整性 8→9（嵌套入 spec），总分 87→88。

**锚点扩展**：§7.9 新增锚点 7（嵌套帧解析走查：LIST→offsets→子帧递归、STRUCT→field_count→子帧递归、递归跳过、深度计数 32 上限）。

**风险与权衡**：
- 嵌套递归解析复杂度 → 深度上限 32 + 读侧响亮报错（防栈溢出/内存炸弹）
- 嵌套帧无 zone_map → 恒 has_stats=0（列表无统计语义，叶子级剪枝是 batch-4+ 可能增量，非承诺）
- 嵌套 enc 与 13-15 保留位冲突 → 13/14 已占，15 仍保留（冻结后新增 enc 走 §4.7 政策）

**边界声明**：plan46 与 plan54 的分界线——改动会影响"另一个进程读同一文件得到不同结果"的进 plan46（排序序/bloom 口径/类型-编码矩阵/映射表），只影响"本进程怎么算"的进 plan54（NULL 三值逻辑/collation/转换矩阵/PHYS→SQL 映射）。两层通过附录 C（PHYS 清单）/D/E/F 交接。

**本轮修订未涉及遗留**：v1.10 文字层已封卷，v1.11 只做增补不修旧遗留。

### v1.10（2026-09-19，第十一轮评审——终验轮，文字层封卷；v1.10b 补：第十二轮终验抓出版本号笔误 v1.11→v1.10 已修，其余零问题——十二轮终局）

第十一轮复核：v1.9 三项全落实、六锚点三次全过、仅余 2 项记法级极小遗留，全部修毕：
1. 走查表"+ num_blocks"记法语义重复（num_blocks 已在 28B 头内，不再单列读取步骤）
2. §7.9 结果表 v1.7 旧记法加演进注记（v1.7 补 0..n-1 → v1.9 闭区间，现行以 v1.9 为准）

**文字层就此封卷**。十一轮轨迹：v1.0 初版 → v1.5 致命级高发（循环依赖/跨文件依赖/自引入 bug）→ v1.6 立 §7.9 演练门 → v1.7-1.9 双轨收敛 → v1.10 终验零阻断。问题量级单调下降（20 → 12 → 4 → 3 → 2 项），v1.10 剩余项为纯记法。**下一步唯一动作：batch-1 前代码级从零解析器（§7.9 正式验收）——位流边界、UTF-8 截断、varint 溢出、NaN payload 保真等实现层歧义在该步关闭，通过即冻结即开源。**（v1.12 注记：该步已执行通过，见附录 G v1.12）

### v1.9（2026-09-19，第十轮评审——文字层收敛终点轮）

第十轮独立复核：v1.8 五项修订全落实、六锚点二次全过、无新增阻断；仅余 3 项同步遗留，全部成立并修毕。**双方结论一致：文字评审到此为止**（本轮问题量级已降至"评分依据表旧词残留"与"记法歧义"，继续文字轮次的成本超过收益）。

1. **§3.2 评分依据表"稀疏 DV"残留（中危，采纳）**：v1.0 旧设计词残留九轮——v1.1 已砍 idx DV 节（§4.4.1 有完整裁决记录），但支撑 §3.1 删除/更新 7 分的依据表仍写"位图 + 稀疏 DV"，依据与正文矛盾。已改为三层合并表述并指向 §4.4.1
2. **§4.4 基表条目注释未同步 v1.7（低危，采纳）**："条目数 = .pax 头 num_blocks" → "= idx 头 num_blocks（自包含；配对校验不等报错）"
3. **indexed_col_ids 值域 Rust 记法歧义（低危，采纳）**：`0..num_columns-1` 在 Rust 是左闭右开区间漏末列——改闭区间 `∈ [0, num_columns-1]` 记法

**状态**：文字层正式关闭。剩余风险（位流边界、UTF-8 截断、varint 溢出）全部移交 batch-1 前代码级从零解析器（§7.9 正式验收），通过即冻结。

### v1.8（2026-09-19，第九轮评审——演练门生效后的收敛轮）

第九轮 = 首轮真正独立的演练走查（评审方按 §7.9 六锚点自行推演）：**六锚点全过、判定可冻结**，仅余 4 项轻量修正。本轮处置 4 项（2 采纳 / 1 已在 v1.7 先行修复 / 1 部分采纳改方案）+ 采纳 1 条流程建议：

1. **keys"严格升序"→"非递减"（采纳）**：术语与"同键重复值允许"矛盾——严格升序数学上不允许相等，按其实现二分查找会误判重复键块
2. **FSST 表行缺 `[公共头]`（评审读 v1.6，现行 v1.7 已修）**：无需动作，changelog 留档
3. **2GB 边界扣减（方向采纳，修法修正）**：评审指出"单行裸字节 > 2GB 报错"未扣块开销是对的，但其 21B 扣减只算块级固定开销、漏列帧开销（公共头 11B + zone_map ≤41B，各 × num_columns）——改判为**组装后终检不变量**（block_len ≤ 0x7FFF_FFFF，语义覆盖一切块而非只覆盖超宽行块）
4. **v1.5 changelog"前 16B"→"前 24B"（拒绝直接改写，补演进链）**：v1.5 时头 20B/CRC 覆盖 16B 是史实，改历史条目=伪造记录；在 v1.7 条目补演进链（16B→20B→24B）
5. **§7.9 补产出可追溯要求（采纳）**：走查发现的每项歧义必须入修订记录并标注处置——演练门产出不可只留对话

**版本状态变更**：文字评审轮次就此关闭（第九轮评审同判：继续文字轮次边际收益为负）；下一步 = batch-1 前的代码级从零解析器（§7.9 正式验收），通过即冻结。

### v1.7（2026-09-19，第八轮外部评审吸收 + §7.9 首轮文字走查执行）

第八轮抓 12 项（3 项 v1.6 自引入 + 9 遗留），全部修毕；**并当场执行 §7.9 首轮文字走查**（八轮评审的核心指令："不要跳过 §7.9 直接修"），走查又自抓 3 个八轮评审都未发现的盲区。

**v1.6 自引入 bug（3）**：
1. **idx num_blocks 入头（头 24B→28B）**：v1.6 走查表写"num_blocks 自 .pax 头"直接违反自家"零跨文件数据依赖"标准——修法 = idx 头加 num_blocks 字段自包含，open 时与 .pax 配对校验；**header_crc32 覆盖随头扩同步 20B→24B**（演进链：v1.5 头 20B/CRC 覆盖 16B → v1.6 头 24B/覆盖 20B → v1.7 头 28B/覆盖 24B；v1.5 changelog 的"前 16B"是当时史实，第九轮评审发现新旧对照易混淆，特此补链，不改写历史条目）
2. **FLOAT_XOR 详细帧体补 validity**：v1.6 修 FSST 漏公共头时，FLOAT_XOR 的 validity? 也漏了——含 null 浮点列会全帧错位
3. **§5.2 基线列回真**：v1.6 统一口径时误把 v5/v4 比率（1.25~1.6x）填进 v4 绝对压缩率基线列（应为 1.6~2.0x）

**遗留 9 项**：bloom 条目"若在"语义定变长（走查表同步）/ FSST sym_1 命名与索引对齐 / VECTOR validity 措辞统一 / v6 占位符声明 / 附录 A 补 idx 头 5 字段 / v4 头 24-31B 禁止跨版本解释 / symbols 展开格式注 / quant(f8) 标注 / 状态改"待 §7.9 通过"

**§7.9 首轮文字走查（本版主交付）**：6 锚点依赖链全部推演打通（结果表已入 §7.9），走查自抓 3 盲区（八轮评审全漏）：①全文件布局紧凑性未声明（补"无对齐填充"）；②indexed_col_ids 值域未定义（补 0..num_columns-1）；③.pax 头 40B 无 CRC 与 idx 不对称（裁决：接受——块级 CRC+idx 配对兜底，不为 40B 头加 CRC）。**剩余风险明确移交**：文字推演覆盖不到的实现层歧义（位流边界、UTF-8 截断）由 batch-1 前代码级演练关闭，那才是 §7.9 正式验收。

### v1.6（2026-09-19，第七轮外部评审吸收 + 从零解析器演练自我走查）

第七轮抓 20 项（19 项成立修毕，1 项评审自认自洽无需改）；**走查过程又自我抓出 1 项七轮评审全漏的跨文件依赖**——实证"文字打补丁"模式已到边际收益为负，v1.6 的主交付不是修复而是 **§7.9 从零解析器演练（冻结验收门）**。

**致命级（4，含走查自抓 1）**：
1. **idx stats_mode 入文件头（头 20B→24B）+ 统计节头前置于统计条目**：v1.5 参数节前置但 mode 仍在条目后——"参数节存在性依赖 mode，mode 位置依赖条目数"构成新循环（第七轮抓）。修法：mode 入头 + `[num_indexed_columns: u32][indexed_col_ids]` 前置于统计条目（顺带定义了"索引列"= 建表 schema 标记，缺省主键列——第八项遗留一并修）
2. **bloom 条目自带 bitmap_len**（走查自抓，七轮全漏）：v1.3-v1.5 写 "num_bits = row_count × bits_per_key"，但 v1.4 基表条目 row_count 已换 block_len，**idx 内无 row_count，位图长度实际依赖 .pax 块帧数据 = 跨文件数据依赖**。修法：`[is_present: u8][bitmap_len: u32][bytes]` 每条目自描述
3. **FSST 详细帧体同步公共头**：4.3 表已改 `[公共头][sym_count]...`，4.3.2 详细帧体漏改（v1.5 改了 FLOAT_XOR/VECTOR 漏了 FSST——"局部修全局不同步"第 N 例）
4. **FSST "按 validity 对齐" 删除**：FSST flags.bit0 恒 0 无 validity，v1.4 遗留句矛盾

**高危（7）**：codebook null 占位同步（0 号保留 null，真实符号 1~distinct）/ FLOAT_XOR leading_width 写死（全局统一位宽，非每值自带）/ 可选节位置规则（数据后、zone_map 前）/ 空块禁止 + 单行 >2GB 报错 / v4 头 32B 布局摘要补全 / 导出接口明确 PaxTable 携带内存层删除集 / DEC128 同列 scale 一致性校验

**中危（8）**：FSST 转义后固定 1 字节写死 / FSST 符号长度 1-8 校验报错 / bitmap 通用格式裁决保留（消费者=大位图封装，小位图直存）/ 5.5/7.6 Windows 环境澄清（drop_caches→RAMMap 等价操作）/ 5.2 压缩率口径统一 1.25~1.6x / 底部版本号/评审状态同步

**结构性新交付**：**§7.9 从零解析器演练**——冻结验收门。要求冻结前从零写最小解析器走查 6 锚点（文件分流/跳块/列帧/特殊帧/删除合并/错误路径），每步字节级示例，发现歧义打回 4.x 重写。这是对"每轮补丁引入新 bug"模式的**流程性解药**：不再依赖评审文字轮次，改为实现视角验证。

### v1.5（2026-09-19，第六轮外部评审吸收——“修复本身也需要反证审计”）

第六轮抓 20 项，本轮完成 20/20（零糟糠），外加上帝视角全局审计追加 1 项（4.6 version=4 头长度 32B 分支），一次编辑覆盖 9 项：

**致命级（3）**：
1. **idx 统计节 mode 3 参数节前置**：参数节移到统计条目之前（v1.4 后置构成循环依赖——条目解析需 bits_per_key/num_bits 在参数节里）；同步修 header_crc32 覆盖范围 = 前 16B
2. **4.3 表 validity 全面补全 + FSST 单源 null**：8/9/10/12 原漏标；FSST frames flags.bit0 恒 0（null 仅 0xFF 哨兵），禁止双份 null 表示；VECTOR ivf assignments 0xFFFF 哨兵；新增 validity 位置统一规则 + forbp 位打包 + dict codes 宽度/null 占位
3. **idx block_len bit31 两侧语义写死**：idx 读侧跳块前 mask 0x7FFF_FFFF；块帧 block_len 恒不置 bit31（两字段同值不同义，靠 mask 约定消歧）

**高危（6）**：
4. **DEC128 scale 位置**：写死 `[scale: u8][value × n]` 每帧一个 scale 前置数据区，非每值重复；有效性在 enc 特有字段后、数据前
5. **4.6 version=4 头长度 32B 分支**：v4 头 32B、v5 头 40B，读侧按 version 分流（上帝视角追加——评审未抓到）
6. **列名节 len: u4 → u32**
7. **文件头 reserved 24-27 修正**：不是 seq
8. **flags 旧句删除**：bit1 释放句与全清零矛盾，删
9. **seq u32 溢出行为**：达到 2^32-1 时写入侧报错强制全量重写，不做回绕不自动 bump seq_high

**中危（11）**：
10. **NaN zone_map 统一**："只参与 max" → "不参与 min/max"（两处矛盾统一为不参与）
11. **可见行公式改 ¬(…)**：原混合极性易误读
12. **Parquet 导出明确过滤已删行**：导出可见行，墓碑不导出
13. **Arrow 进出口税口径改相对基线**：原"<5ms 绝对值"与 2.4 相对提升口径不一致，改为"batch-1 后同基座复测不退化 >10%"
14. **诚实声明压缩范围**：1.5~1.6x → 1.25~1.6x
15. **idx version 独立演进**：idx version 与 .pax version 独立，v5 只接受 idx version=3
16. **VECTOR quant 位置**：仅 f8，f16/f32 省略
17. **FLOAT_XOR zone_map 引用统一**：与 4.3.0b 一致
18. **块帧 block_len 口径**：不含 CRC，与 idx 同
19. **keys 排序**：块内升序、块间可能重叠（增量追加）
20. **zone_map null_count distinct_count u64→u32**

**上帝视角全局审计结论**：本轮修复揭示了一个模式——修复本身也需要反证审计。v1.4 的 +8 算术错误、overlaps 符号位冲突 都是上一轮"修复"引入的新 bug。冻结前必须做一次全局扫描，确保同类问题不重复。已完成四类扫描：
- **位序**：全文无 LSB-first/LSB 混用
- **宽度**：u4/u8/u16/u32/u64 语义全文一致
- **哨兵**：所有帧的 null/删除哨兵已写死（0x00/0xFF/0xFFFF/0xFFFFFFFF）
- **前置依赖**：idx 参数节 vs 条目 的循环已破

### v1.4（2026-09-19，第五轮外部评审吸收——10/10 成立，零糟糠）

第五轮在 v1.3 基础上抓出 10 项，其中 2 项（block_len 算术、overlaps 符号位）是 v1.3 修复自身引入的新 bug——**修复本身也需要反证审计的实证**：

**致命级（3）**：
1. **block_len 算术修正**：`块尾 = 块首 + 4 + block_len`（v1.3 写 +8 多加 CRC 4B，跳块错位 4 字节）；idx 基表条目同口径
2. **overlaps 标志迁移**：key_min 符号位复用 → **block_len bit31**（v1.3 复用 key_min 符号位，负主键会被误读为 overlaps=1 静默失效剪枝；块物理上限远小于 2GB，bit31 恒空置可用）
3. **文件头 flags 清零**：bit0"bloom 在 idx"删除——bloom 存在与否由 idx 统计节 mode 自描述（v1.1 已立自描述原则，v1.3 文件头残留越权描述自相矛盾）；15 位全保留

**高危/中危（7）**：
4. FLOAT_XOR 帧体：删除 `[region 头][phys]` 重复（phys 已在公共头），帧体 = 公共头 + base/leading_width/xorpacked/zone_map
5. FSST 符号索引映射写死：0x00=转义、0xFF=null 哨兵、有效索引 1..sym_count、**sym_count ≤ 254**（v1.1 的 ≤255 与双哨兵冲突）
6. VECTOR 帧体删除重复 `[validity]`：存在性由公共头 flags.bit0 控制，位置统一公共头后
7. 4.3 列帧族表全表重写为 `[公共头][特有字段]` 形态（v1.3 表格仍展开头字段与 4.3.0a 顺序不一致）
8. idx 统计节 mode 1/2 **废弃裁决**：v4 的 per-块全量统计已被块帧 zone_map 取代，idx 重复维护无意义；v5 只允许 mode 0/3，读侧遇 1/2 报错
9. DEC128 scale 布局写死：`[scale: u8][value × n: 16B]` 每帧一个 scale 前置整个数据区（非每值），不参与 zone_map
10. 底部文档版本号 1.1 → v1.4（v1.3 漏改元数据残留）

**评审确认已自洽**：评分矩阵 10 行加总、40B 头、idx seq 对齐、enc_tag 空间、batch 命名、压缩率口径——全部复核通过无需动。

### v1.3（2026-09-19，第四轮外部评审吸收 + 自我反证审计）

第四轮评审（v1.2 基础上）确认评分矩阵/兼容政策已自洽，新抓 14 项；其中 3 项为本轮前半已修（idx bloom 格式/墓碑语义/键来源），本轮处理 11 项，另自查追加 1 项（列名节缺失——v1.0/v1.1/v1.2 三版全漏，四轮评审也没抓到）：

**致命级**：
1. **4.3.0a 列帧公共头补全**：enc_tag(u8)+data_count(u32)+frame_len(u32)+phys(u8)+flags(u8) 固定 11B 写死——帧布局表的 `[...]` 有了定义，frame_len 使列帧可跳过（与 block_len 同理）
2. **4.4.1 增量删除协议补全**：三层合并模型（块帧位图∪内存热区删除集∪WAL delta_keys 重放）+ 读路径不扫 WAL 的性能保证 + compaction 触发契约 + "为什么不要 idx DV"裁决记录（Iceberg DV 是无 WAL 补偿，PKS 有 WAL，铁律 8）
3. **keys 排序语义补全**：块内严格升序；块间不要求全局有序、承诺区间不重叠——增量追加产生重叠时 idx 条目标 `overlaps=true` 读侧保守放行（剪枝是提示不是承诺），重叠由 compaction 消除

**高危/中危**：
4. 4.1 与 4.6 version 矛盾统一：version=4 仅 batch-1 过渡期、version<4 报错（"version<5 报错"作废）
5. 4.1 标题 32B→40B 修正（v1.2 扩宽遗留）
6. 附录 A 全量重写（40B 布局 + 列名节 + 列帧头偏移 + 字节序行）
7. VECTOR quant 修正：仅 f8 需要量化参数，f16/f32 原值存储（f16 有 quant 会导致解析器错读）
8. zone_map 逐字节写死：has_stats=0 时整节 1B；min/max 各 16B 定宽；null/distinct_count u64→u32；NaN 按位模式保留、只参与 max
9. FSST null 占位定义：0xFF 哨兵（0x00 已被转义占用）
10. DEC128 scale 入帧（u8 前置数据）——原"schema 回填"违反帧自描述原则
11. 全局字节序声明：全格式统一小端 LE（含位图 bit 序、varint）
12. **列名节（4.1.2）补全**：`[len:u4][utf8]×num_columns`，列序契约——四轮评审与三版自审均漏，冻结阻断项

**评审确认无需修**：评分矩阵全 10 行加总复核全对；idx 头 20B 自洽；5.2/5.4 口径已一致；5.5 已是 47GB。

**接受评审定位结论**：v5 spec 非代际跃迁（压缩 1.25-1.6x/扫描 1.6x），量级提升在 batch-4/5 超车项——3.5.1 诚实声明已载，本版维持。

### v1.2（2026-09-19，四文档交叉核对：architecture.md / AUDIT-SOP.md / roadmap.md / plan51）

核对结论：**架构方向零冲突**（二进制管道/插件优先/零包袱/Arrow 旁路均与四文档同频），不动架构；修正账目 6 处：

1. **§5.5 硬伤修复**：测量环境"64GB RAM"改本机真实口径 47GB（AGENTS.md 实测）——错误环境会让性能章节可信度全毁；顺带挂上本机纪律（CARGO_BUILD_JOBS=4 / 内存核算门 / bench 独占）
2. **§2.1 架构图对齐 architecture.md §3.1**：Arrow 从"主通道"改为"旁路（feature `payload_formats` 默认关，v1.6）"；主序列化边界 = DsqpRequest/Response 唯一出入；中间层改为真实双态（CompactValue 行式 + ColumnarChunk 列式直通）
3. **§2.4 进出口税以 plan51 实测替代拍脑袋目标**：P0 直通 3.7x / P1 直灌 ≥16x / SchemaCache 8.4x / simd-json 否决——plan51 恰好把本计划 §2.2 说的"零拷贝链只差一跳"焊上了，直接引用；新增 batch-1 后同基座复测点
4. **§7.7 新增编解码同源纪律**：plan51 实锤的 bitcask V3 类型错位（encode 按运行时类型/decode 按 schema，静默损坏）反向验证 v5 帧自描述（PHYS 帧头）的结构价值；全部 enc 帧 roundtrip 测试必须含类型错配注入用例
5. **§7.6 补双口径纪律 + SF=10 三方对拍门**（AUDIT-SOP 门 5）：SF=0.5 是口径惯例基准，性能门 = tpch_compare_sf10 对拍文件每轮更新，两者不互替
6. **§8.1 batch-1 交付物补文档回写三处**（§7.8 同步新增）：architecture.md 存储格式节 / roadmap.md 版本行（格式 v5 与产品 v5.x 撞名消歧）/ 本文件实测分回填；Phase A 删旧按铁律 9 留处置注释

### v1.1（2026-09-19，吸收 DeepSeek 评审）

**吸收 14 项**：
1. 块帧 keys 语义定义（排序键 i64，升序强制，无主键表用行号映射）——致命级漏洞修复
2. seq 宽度统一（文件头 32B→40B，seq 拆 low/high 两 u32 对齐 idx u64）
3. idx 自描述化（统计节 mode 自声明，砍 .pax flags 越权描述 idx 内容）
4. 公共帧字段二进制格式定义（4.3.0 新增：validity/zone_map/offsets varint/codebook/bitmap 逐字节规范）
5. FLOAT_XOR 帧体修正（表与详节统一，F32/F64 base 宽度随 phys，位流格式写死）
6. FSST 符号数 256→255（0x00 转义保留，与论文对齐；sym_count u16→u8）
7. VECTOR 帧量化参数补齐（quant 8B×dim 反量化）、IVF 桶号 u32→u16（0xFFFF null 哨兵）、索引开关改 per-column 帧头位
8. 块帧补 block_len（自描述块长，idx 损坏时可顺序恢复）
9. 兼容矛盾统一（4.6 重写：v4 仅 batch-1 过渡期支持，v3 读路径承诺作废）
10. 批次改名 batch-1/2/3（消除与 version=5 的版本号混淆）
11. 回滚预案对齐零包袱（v5→v4 降级写路径否决）
12. 块边界算法补定义（4.1.1：先到先切/压缩前字节口径/文件级统一/超宽行独占块）
13. 评分矩阵总分重算（8 处算术错误修正：v5 88→87、DuckDB 97→95、CH 92→91、Iceberg 92→94、v1 26→31、v2 44→40、v3 53→51、v4 57→63）
14. 压缩率口径统一（5.2 基线 1.0x 错误→1.6~2.0x 按类型；5.1 字典帧表述矛盾修正）

**驳回 3 项（带理由）**：
1. ~~删除信息双份需明确主从~~ → 更彻底：**直接砍 idx DV 节**。PKS 有 WAL（delta_keys 机制现成），Iceberg DV 是无 WAL lakehouse 的补偿设计，抄它属过度设计；删除真相源唯一 = 块帧位图
2. ~~VECTOR ivf_assignments 保持 u32~~ → 改 u16 桶号（质心数 k 实际远小于 65536，u32 浪费 2n 字节）
3. ~~hnsw_ptr/hnsw_ef 统一~~ → 不是统一是**删除**：HNSW 不入格式（运行时内存索引，重启重建），持久化向量索引只有 IVF

**自查追加 2 项**（比评审更进一步的发现）：
1. 评分矩阵不止 4 个总分错——v1-v4 历史版本总分全错（已重算修正）
2. 文件头 32B 根本装不下 u64 seq——头部扩为 40B（v5 是新 version 分支，头长随 version 判定，零包袱优势）

**定位修正**：诚实声明扩充——v5 spec 本身不是代际跃迁（压缩 1.5-1.6x/扫描 1.6x 属增量优化），定位是**终局基座**（统一版本+原子性+功能补全+挂点预留），量级跃迁靠 batch-4/5 超车项与零包袱演进速度。

### v1.0（2026-09-19，初版）

初版八章结构，基于 v1-v4 考古 + 百家调研 + 两轮用户评审。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`ab029e692`（Batch 1 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-executor/src/columnar_ops/pax_query/mod.rs:1`
  - `crates/pks-format/src/lib.rs:1`
  - `crates/pks-format/src/pax/mod.rs:1`
- **登记册 note**：代码实证：PAX v5 格式落地（`pax_v5_*`/`pax_format_fuzz_tests.rs` 等，见 MEMORY 引擎事实）（agent 代码交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

