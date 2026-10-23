# plan54：PKS 类型系统规格（类型适配层）

> 版本：v3.4（代码落账：D10 VECTOR/嵌套 DDL 入口全修 + D9 JSON 写/CompactValue 直写两路径专属 TypedColumn 收口（含 v5 落盘往返实锤）；D9 第二阶段 ColKind 线格式耦合缩窄至 batch-4）
> 状态：**文档层 + D9 第一/二路径、D10 完成。剩余 = D9 第二阶段（ColKind 线格式耦合，batch-4）+ Decimal 溢出纠正候选（与 D6 联动拍板）+ 时区 UDF（P2）+ §5.3 拍板（plan52）**
> 定位：plan46 的下游规格——plan46 管"盘上字节"，本规格管"类型在引擎内的流转与委托"
> 前置依赖：plan46 §4.7.3 边界声明 + 附录 C/D/E/F（v1.11 已定死，本规格的稳定对接面）
> 设计总原则（用户拍板 2026-09-19）：**站在 sqlparser + DataFusion 肩膀上，不重复造轮子**

---

## 目录

1. [定位与边界](#1-定位与边界)
2. [三段映射（PKS 责任层）](#2-三段映射pks-责任层)
3. [委托语义清单（= DataFusion 行为）](#3-委托语义清单-datafusion-行为)
4. [偏离清单](#4-偏离清单)
5. [Gap 清单](#5-gap-清单v30-重写写窄读宽格局已变)
6. [类型修饰符](#6-类型修饰符)
7. [用户自定义类型](#7-用户自定义类型)
8. [实施路线](#8-实施路线)

---

## 1. 定位与边界

### 1.1 三段责任链（谁负责什么，实测现状）

```
SQL 文本 ──sqlparser──► AST(DataType) ──translator.rs──► FieldType(16) ──┬──arrow_conv.rs──► Arrow ──► DataFusion 执行
                                                                          └──pax_table_write.rs──► ColKind(4) ──► PHYS(25) 落盘
```

| 环节 | 负责方 | PKS 角色 |
|---|---|---|
| SQL 语法/类型名解析 | **sqlparser** | 零实现，直接消费其 `DataType` AST |
| 查询执行语义（类型提升/coercion/三值逻辑/CAST/聚合） | **DataFusion** | 零实现，`PksTableProvider` 注册即获得 |
| Schema 层逻辑类型 | **FieldType**（pks-common） | PKS 自有，16 变体 |
| 落盘物理类型 | **PHYS**（plan46 附录 C） | PKS 自有，26 个 |
| 类型映射（SQL↔FieldType↔Arrow↔PHYS） | **本规格** | PKS 必须自己写的全部内容 |

### 1.2 设计总原则（v2.0 立，用户拍板）

1. **继承优先**：sqlparser/DataFusion 的默认行为 = PKS 的默认行为。本规格**不重新定义** NULL 三值逻辑、类型提升矩阵、CAST 语义、聚合 NULL 处理、ORDER BY 规则——这些全部委托 DataFusion，跟随其版本升级（§3）
2. **SQL 标准为最终仲裁**：仅当 DataFusion/sqlparser 行为偏离 SQL 标准且该偏离伤害正确性时，PKS 层纠正（wrapper/配置实现，**不 fork**）；无害偏离（如实现定义项）跟随
3. **plan54 只写三类内容**：①三段映射表（§2，PKS 独有职责）；②偏离清单（§4，代码实测的坑）；③gap 清单（§5，逻辑层与物理层的覆盖差）
4. **不重复 plan46**：PHYS 布局/排序序/哈希口径/类型-编码矩阵见 plan46 附录 C/D/E/F，本规格只引用

### 1.3 与 plan46 的分工（v1.1 表保留，衔接点更新）

| 归 plan46（存储格式） | 归 plan54（类型适配） |
|---|---|
| PHYS 集合与帧布局（附录 C） | SQL→FieldType→PHYS 映射（§2） |
| 排序序与 zone_map 比较语义（附录 D） | collation 委托 DataFusion + 与附录 D 的衔接声明（§3.2） |
| bloom 哈希输入字节口径（附录 D） | —（无类型层职责） |
| 类型-编码适配矩阵（附录 E） | —（写侧选码时引用） |
| PHYS→Arrow/Parquet 映射（附录 F） | FieldType→Arrow 映射（§2.3，与附录 F 对账） |
| 嵌套帧结构与深度上限 | 嵌套 SQL 语法（batch-4 后编写） |

---

## 2. 三段映射（PKS 责任层）

> 全部为代码实测事实（2026-09-19 盘点），规格化钉死。行号为当日锚点，漂移以符号名为准。

### 2.1 第一段：SQL 类型名 → FieldType（DDL 入口）

实现：`crates/pks-sql-compat/src/translator.rs:16`（`sql_data_type_to_field_type`）

**v3.0 重盘（2026-09-22）**：translator 已被 plan55 语料兼容批次扩展（BIT/SET/YEAR/GEOMETRY/FIXED，:105-144），Vector/Array/Struct 仍走 `_ => Err`——下表为当前全集：

| sqlparser DataType 族 | FieldType | 备注 |
|---|---|---|
| INT/INTEGER/INT2-8/BIGINT/SMALLINT/MEDIUMINT（含全部 Unsigned 变体） | `I64` | **整数族归一**（含无符号→有符号，§4.1 D1） |
| FLOAT/FLOAT4/8/DOUBLE/REAL/DOUBLE PRECISION | `F64` | 浮点族归一 |
| DECIMAL/NUMERIC/DEC/BigNumeric | `Decimal{p,s}` | 无参默认 {38,0}（translator.rs:119 附近）；**值域 1≤p≤38、0≤s≤p，越界（如 DECIMAL(50,2)）建表响亮报错——对齐 plan46 附录 C PHYS 9 v1.11 值域** |
| BOOLEAN/BOOL | `Bool` | — |
| DATE | `Date` | — |
| TIMESTAMP/TimestampNtz/DATETIME/**TIME** | `Timestamp` | ⚠️ **TIME 也归 Timestamp**（§4.1 D2 修复项，写路径 TemporalKind::Time 两处已就绪 pax_table_write.rs:136/602，只差本行） |
| VARCHAR/NVARCHAR/CHAR/TEXT 族/CLOB | `String` | — |
| BLOB/BINARY/VARBINARY/BYTEA 族 | `Bytes` | — |
| ENUM(...) | `Enum{values}` | MySQL/CH 风格 |
| JSON/JSONB | `String` | ⚠️ 非 `Json` 变体（§4.1 D3 裁决项） |
| UUID | `Uuid` | — |
| **BIT(n)/BIT VARYING/VARBIT**（plan55 新增） | `Bytes` | MySQL 位串按字节存（避开 fast_scan V3 位 packed 协议 shift overflow，translator.rs:105-115 注释钉事故） |
| **SET('a','b')**（plan55 新增） | `Enum{values}` | MySQL 多值枚举集合 |
| **YEAR**（Custom 匹配，plan55 新增） | `I64` | 1901~2155 数字语义 |
| **GEOMETRY 族**（BATCH-14 新增） | `Bytes` | WKB 原始字节（PKS 无空间类型） |
| **FIXED**（MySQL NUMERIC 同义词） | `String` | 精度标度缺席降级（表能建是级联链第一张骨牌） |
| Custom 其他（无对应枚举，BATCH-19） | `String` | 定长/变长字符串语义 |
| **VECTOR/ARRAY/LIST/STRUCT** | ❌ **`_ => Err`** | §4.1 D10——帧层已就绪，DDL 入口未开（vector dim 无法在 SQL 声明） |
| 其他 | **响亮报错** | 指引走 DSQP schema API |

### 2.1a 未映射 42 成员分账（v3.1，2026-09-22 集合 diff 实测）

sqlparser 0.62 DataType 枚举 116 成员 vs translator 74 个映射臂，42 个差额分四类：

| 类别 | 成员 | 处置 |
|---|---|---|
| **①SQL 标准类型漏映射** | INTERVAL | **✅ 已修（v3.2）**——原生 FieldType::Interval 变体全链落地（Arrow MonthDayNano 同构，见 D11 行） |
| **②同义词漏网（一行补齐的低垂果实）** | Bytes / CharLargeObject / Float32 / RealUnsigned | **✅ 已修（v3.2）**——四臂已落（Bytes(None)/CharLargeObject(None) 带参模式，Float32/RealUnsigned 归 F64） |
| **③ClickHouse 方言族** | UInt8/16/32/64/128/256、UHugeInt/UInt128、HugeInt、Int128/Int256、UBigInt/USmallInt/UTinyInt、Signed/SignedInteger/Unsigned/UnsignedInteger、Date32、Datetime64、FixedString、LowCardinality | **显式不补（语料驱动）**——PKS 非 CH 兼容目标；落 `_ => Err` 响亮报错即正确行为。CH 语料进 SLT 再按需补 |
| **④无引擎能力对应（拒绝正确）** | TsVector/TsQuery/Regclass（PG 全文检索）、AnyType/Unspecified/Nested/Tuple/Union/Table/NamedTable/Trigger/Map/GeometricType/Nullable | **保持拒绝**——全文检索无引擎、触发器非类型（方言误入）、Map=LIST of STRUCT 语义（D10 落地后经 STRUCT 表达）、GeometricType 走 Custom 几何名单 |

> 注：`GeometricType`（方言属性）与 Custom("geometry")（名称匹配，translator.rs:131-139）是两条路——后者已通，前者走 `_ => Err` 无碍。

### 2.2 第二段：FieldType → Arrow DataType（查询出入口）

实现：`crates/pks-datafusion/src/arrow_conv.rs:27`（`FieldType → DataType`）

| FieldType | Arrow DataType | 备注 |
|---|---|---|
| I64 / Serial | Int64 | Serial 即自增 I64 |
| F64 | Float64 | — |
| String / Json / Enum | Utf8 | Json 序列化为文本（arrow_conv.rs:32） |
| Bool | Boolean | — |
| Bytes | Binary | — |
| Date | Date32 | — |
| Time | Time64(Microsecond) | — |
| Timestamp | **Timestamp(Second, None)** | ⚠️ 秒级精度（§4.1 D4 修复项——与 plan46 微秒口径矛盾；值消费侧 :692/:792 同口径需同步改） |
| Decimal{p,s} | Decimal128(p, s) | — |
| Array{t,len} | List(元素类型) | 长度约束不入 Arrow |
| Struct{fields} | Struct(子字段) | — |
| **Vector{dim}**（v3.0 重盘新增） | **FixedSizeList(Float32, dim)** | batch-3 已实装（arrow_conv.rs:34）；值承载双形态兼容：CompactValue::Vector 或存量 JSON 数组字符串（:1483-1485 注释）；维度不符按 null 行处理 |
| Uuid | FixedSizeBinary(16) | — |
| 反向：List(t) | Array{element_type, None} | arrow_conv.rs:1814 递归推断元素类型 |
| 反向：Struct | Struct{fields} | 递归推断字段 |

> 本段同时是 `PksTableProvider`（DataFusion 数据源，pks_provider.rs:88）的 schema 出口——DataFusion 拿到 Arrow 类型后，一切执行语义自动接管（§3）。

### 2.3 第三段：FieldType → ColKind → PHYS（落盘）

实现：`crates/pks-storage/src/pax_backend/pax_table_write.rs:77`（`ColKind::from_field_type`）+ `pax_io.rs:119`（`typed_fixed_raw` 分派）

**v3.0 重盘——D7 已核实（2026-09-22），三层现状拆开写**：

**① 值流层（`typed_fixed_raw`，pax_io.rs:178-199）——已就绪 ✅**：`Date→(PHYS_DATE,4)` / `Time→(PHYS_TIME,8)` / `Timestamp→(PHYS_TIMESTAMP,8)` / `Uuid→(PHYS_UUID,16)` / `IPv4/IPv6/MacAddr/Point/Rect` 全部有专属分派——plan46 附录 C 的 PHYS 5/6/7/18-24 **不是死定义**，帧层能写能读。

**② JSON 行写路径的 ColKind 漏斗（`from_field_type`，pax_table_write.rs:77-94）——瓶颈 ❌**：`_ => ColKind::I64` 把 Date/Time/Timestamp/Uuid/Serial 全压成 `TypedColumn::I64 → PHYS_I64(0)`；且**没有 Vector/Array/Struct 分支**——JSON 直写遇这些类型会被当 I64 列处理（潜在错误路径，见 §4.1 D9）。temporal 特例：ColKind::I64 内部有 `FieldType::Date/Time/Timestamp → TemporalKind` 二次分派（:134-139，ISO 字符串→days/us/secs 转换），但**产物仍是 TypedColumn::I64**，zone_map 用 ColumnValue::I64——物理标签丢失。

**③ 旋转路径（bitcask→PAX，`ColumnBlock::from_values`）——已就绪 ✅**：CompactValue 直接探测类型构造 `TypedColumn::Date/Vector/List...`，过 `build_v5_frame` 走专属车道。

| FieldType | JSON 行写路径实际落盘 | 旋转/DSQP 路径实际落盘 |
|---|---|---|
| I64 / Serial | I64(0) | I64(0) |
| F64 | F64(1) | F64(1) |
| Bool | BOOL(8) | BOOL(8) |
| String / Bytes / Json / Enum / Decimal | STR(10)（Decimal 走字符串协议，D6 已钉） | 同左 |
| Date | ~~I64(0)~~ **DATE(5)（v3.4 D9 修复）** | DATE(5) |
| Time | ~~I64(0)~~ **TIME(6)（v3.4 D9 修复）** | TIME(6) |
| Timestamp | ~~I64(0)~~ **TIMESTAMP(7)（v3.4 D9 修复）** | TIMESTAMP(7) |
| Uuid | ~~I64(0)~~ **UUID(18)（v3.4 D9 修复）** | UUID(18) |
| Vector{dim} | ~~I64(0)~~ **VECTOR 车道 enc 12（v3.4 D9 修复）** | VECTOR 车道 enc 12 |
| Array / Struct | DDL 已通（v3.4 D10）；行写载体 LIST enc 13 / STRUCT enc 14 | LIST enc 13 / STRUCT enc 14 |

> **D7 结论 v3.4 终态**：JSON 行写与旋转路径的双 PHYS 分叉已消（两路径同落专属 PHYS，值字节零漂移——`pax_write_d9_typed_column_tests` 9 测试 + v5 落盘往返实锤）。同列双 PHYS 仅余历史块（升级前写入的 I64(0)），读侧按 TypedColumn 变体分派照读不坏，跨块混合同表不构成损坏。

> **D7 结论改判（原"batch-1 核实项，冻结前必须闭合"已过时——冻结 v1.12 已发生）**：格式层无恙，缺的是 JSON 行写路径的 ColKind 漏斗改造（§4.1 D7/D9 处置方案）。同一列经 JSON 写与旋转写会得到**不同 PHYS**——读侧两者都能解（typed_fixed_raw 与 read 臂都认 I64 与专属标签），不构成数据损坏，但 zone_map 语义/统计/导出桥（附录 F 按 PHYS 映射）会分叉。

### 2.4 反向：Arrow → SQL 类型名（typeof 出口）

实现：`crates/pks-sql-compat/src/date_functions.rs:1059`（`typeof` UDF）

| Arrow DataType | 输出名 |
|---|---|
| Int8/Int16/Int32/Int64 | TINYINT/SMALLINT/INTEGER/BIGINT |
| Utf8 | VARCHAR |
| Decimal128(p,s) | DECIMAL(p,s) |
| List(t) | `T[]` 形式 |
| Struct | STRUCT(a BIGINT, ...) 形式 |

> 本表为 DataFusion 类型名的 MySQL 方言渲染——**跟随 DataFusion 类型集变化自动扩展**，PKS 不独立维护语义。

---

## 3. 委托语义清单（= DataFusion 行为，不重新定义）

> **本节是"不造轮子"承诺的正文**：以下语义全部委托 DataFusion，plan54 不定义规则，只定义**验证方式**——每项用回归测试钉死关键行为（测试锚定 > 文档复述，文档会漂移，测试不会）。

| 语义项 | 委托给 | PKS 验证方式 |
|---|---|---|
| NULL 三值逻辑（NULL+1=NULL、NULL=NULL→UNKNOWN、三值 AND/OR） | DataFusion 表达式求值 | 回归测试：三值逻辑真值表抽样断言 |
| 隐式类型提升/coercion（I32+I64→I64、Int→Float 等） | DataFusion TypeCoercion | 回归测试：混合算术/比较用例 |
| CAST 显式转换（含失败报错行为） | DataFusion cast 函数族 | 回归测试：CAST 失败路径响亮报错 |
| 聚合 NULL 处理（COUNT(*) vs COUNT(col)、SUM 全 NULL→NULL） | DataFusion 聚合算子 | TPC-H Q1/Q10 类查询对拍 |
| ORDER BY 的 NULL 位置 / ASC/DESC 组合 | DataFusion 排序算子 | 回归测试（DataFusion 默认行为即 PKS 默认） |
| NaN/-0 比较语义 | DataFusion | ~~回归测试~~ **v3.3 已固化**：排序友好 NaN（NaN=NaN true、NaN 最大，同 PG 反 IEEE）——§4.2⑥，delegation_semantics.rs `s3_nan_semantics` |
| 字符串比较/collation | DataFusion（byte-wise 默认） | 与 plan46 附录 D 衔接声明见 §3.2 |
| LIKE/正则/字符串函数 | DataFusion 内置函数 | pks-sql-compat 已有函数层薄适配 |

### 3.1 PKS 自定义 UDF 契约（v2.1 补——委托清单的例外面）

pks-sql-compat 的自定义 UDF（`typeof`、`DATE_ADD`/`DATE_SUB` 等，date_functions.rs）**不是 DataFusion 原生**，是 PKS 自有行为面。三条契约：

1. **行为锚定**：每个 UDF 的行为契约由 pks-sql-compat 模块内测试锚定（延续现状），plan54 不逐个复述
2. **类型出口纪律**：UDF 输出类型必须走 §2.4 反向映射表（Arrow DataType → SQL 名），禁止私造类型名字符串
3. **升级联动**：DataFusion 版本升级时，UDF 随 **§3 委托回归 + UDF 自有模块测试**双重跑绿——UDF 本身不在委托清单内（§3.1 即"例外面"），验证自成一组；它依赖 DataFusion 的 ScalarFunction trait，属被升级影响面

### 3.2 版本策略

- Cargo.lock 锁定 DataFusion 版本；升级 = 一次显式 PR + §3 全表回归测试跑绿
- **禁止**在 PKS 侧 re-implement 任何上表语义（PR 自检问题："这能在 DataFusion 里做吗？"）

### 3.3 与 plan46 附录 D 的衔接 + collation 扩展点声明（v2.1 补）

- 盘上 zone_map/keys 比较 = **字节序口径**（plan46 附录 D.1，冻结义务）
- 查询层比较 = DataFusion 语义（当前为 byte-wise 默认）
- 衔接规则：**查询层 collation 排序时，zone_map 剪枝按"byte-wise min/max ⊆ collation 序"保守放行**（可能多扫不算错，plan30"剪枝是提示不是承诺"语义）——已在 plan46 附录 D.1 声明，此处重申为两层契约
- **collation 扩展点声明（显式留白，不留空白）**：当前 PKS 查询层排序**仅 byte-wise**——中文/日文/韩文等 Unicode collation 排序不支持（"张三/李四"按字节序非拼音序）。这是 DataFusion 上游能力边界，PKS **不单独造 collation 引擎**（肩膀原则）；如 plan52 竞争路线确认中文排序为差异化项，走 UDF/表达式扩展（pks-sql-compat 层）而非改排序内核。本声明封存"未定义"状态，§4.2 实测清单可加一条"DataFusion collation 支持面实测"

---

## 4. 偏离清单

### 4.1 PKS 代码实测偏离（2026-09-19 盘点，逐条裁决）

| # | 偏离 | 实测出处 | 裁决 |
|---|---|---|---|
| D1 | 整数族（含 unsigned 全部宽度）DDL 归一为 I64 | translator.rs:22-42 | **接受**（OLAP 归一，v5 PHYS I4-I32 保留给直灌/物化路径；SQL 层统一 I64 简化点查键语义） |
| D2 | DDL `TIME` → Timestamp（FieldType 有独立 Time 变体却接不到） | translator.rs:66 | **修**：`Dt::Time(_,_)` → `FieldType::Time`（一行修复，消除 DDL 与 schema API 不一致） |
| D3 | DDL `JSON/JSONB` → String（非 Json 变体） | translator.rs:102 | **接受**（JSON 物理落盘本就 STR/JSON(24) 文本；但**落盘 PHYS 应为 JSON(24) 而非 STR(10)**，随 D7 一并核实） |
| D4 | FieldType Timestamp → Arrow **秒级** Timestamp(Second) | arrow_conv.rs:38 | **修**：改 `Timestamp(Microsecond, Some("UTC"))`——对齐 plan46 附录 C PHYS 7"UTC 微秒"口径；**当前为正确性缺陷**（亚秒数据经 Arrow 出口丢失）。**时区语义（v2.1 补）**：FieldType 不增 TZ 变体——盘上恒 UTC（plan46 附录 C PHYS 7 唯一存储口径），时区显示/转换 = SQL 层函数职责（委托 DataFusion 现有时区能力或 pks-sql-compat UDF；具体函数面归 §4.2 实测后定，不预填） |
| D5 | unsigned 整数无符号语义丢失 | translator.rs:34-42 | **接受**（与 D1 同源；SQL 层无 unsigned 类型是 MySQL 兼容的已知折衷，文档化即可） |
| D6 | Decimal 全链路字符串协议（ColKind::Str） | pax_table_write.rs:87-90 | **接受**（TPC-H 静默清零事故已钉注释；Arrow 桥已转 Decimal128 正式协议，arrow_conv.rs:50） |
| D7 | 时间/UUID 落盘 PHYS 分裂：JSON 行写路径落 I64(0)，旋转路径落专属 PHYS 5/6/7/18 | **已核实（2026-09-22）**：pax_table_write.rs:92 `_ => ColKind::I64` vs pax_io.rs:183-194 `typed_fixed_raw` 专属分派 | **改判为 P1 普通代码项**——格式冻结 v1.12 已发生且附录 C 非死定义（帧层双向就绪），不构成格式错误；但同列双 PHYS 导致 zone_map 语义/附录 F 导出桥分叉。处置 = ColKind 漏斗改造（见 D9 统一方案） |
| D8 | FieldType 无 IPv4/IPv6/MAC/POINT/RECT/I4-U16/F32/U32 逻辑类型（PHYS 有） | field.rs vs pax_io.rs:188-199 | **进 §5 gap 清单**（TypedColumn 层已有全部变体，缺的只是 FieldType 门面） |
| **D9**（v3.0 新增，**v3.4 部分落码**） | **ColKind 漏斗改造缺位**：`from_field_type` 无 Vector/Array/Struct 分支——JSON 行写路径遇到这三类被当 I64 列处理（temporal 特例仅覆盖 Date/Time/Timestamp 且产物仍是 I64） | pax_table_write.rs:77-94 | **v3.4 落码（两路径收口，2026-09-22）**：①JSON 行写路径（build_value_column）前置专属分派——Date/Time/Timestamp/Uuid/Vector 直产专属 TypedColumn（值转换函数与原 temporal 特例同源，值字节零漂移，仅 PHYS 标签升级 5/6/7/18/12）；②CompactValue 直写路径（build_block_generic）temporal 产物升级专属变体 + zone_map 专属变体（signed_int_of 已覆盖 → 剪枝从 rank 放行变 i128 精确比），Vector/Uuid 前置分派（此前 Vector 落 I64 垃圾路径实锤）。**存量兼容**：读侧 typed_get_compact 按 TypedColumn 变体分派，存量 I64(0) 块照读（测试锚定）；v5 帧写侧 typed_fixed_raw/try_vector_raw 专属车道自动承接，落盘往返测试实锤。**第二阶段（未做，线格式耦合）**：ColKind 枚举扩变体 + ColAcc/decode_slow_path_field/rotation_cluster/fast_path 同步——build_block_from_raw 按 ColKind 宽度表解 V2/V3 二进制载荷（存量盘上载荷 Date 是 8B I64 宽度写的），枚举扩变体须带线格式版本门控，随 batch-4 嵌套实现期一并做 |
| **D10**（v3.0 新增，**v3.4 已修**） | **VECTOR/嵌套的 SQL DDL 入口缺失**：`Dt::Vector`/`Dt::List`（sqlparser 数组/自定义类型）无映射臂，落 `_ => Err`——格式层（enc 12/13/14 读写闭环）、值层（FieldType::Vector/Array/Struct + CompactValue + TypedColumn）、Arrow 桥（FixedSizeList/List/Struct）全就绪，唯独 SQL 用户声明不出这些列 | translator.rs:161 `_ => Err` | **v3.4 已落码（2026-09-22）**：①`VECTOR(dim)` Custom 匹配（先例 YEAR/FIXED）——modifiers[0] 解析 dim（u16 域校验 + 零维/缺参/非法值响亮报错）；②`ARRAY<T>`（AngleBracket）/`Array(T)`（Parenthesis）/`T[n]`（SquareBracket，size→length）三括号形态 → FieldType::Array 递归映射，元素类型未映射整体报错，裸 ARRAY 两层拒绝（文本层 GenericDialect parse 即拒"Expected: <"探针实锤 + AST 层 ArrayElemTypeDef::None 显式错误消息）；③STRUCT 尖括号形（GenericDialect）与括号形（DuckDbDialect，方言能力门 supports_struct_literal/parse_duckdb_struct_type_def 探针实锤）→ FieldType::Struct，匿名字段按序 col0/col1 占位（enc 14 字段名节要求非空）。测试 test_type_map_vector_array_struct_ddl 全绿（含方言分桶 + 错误面） |
| **D11**（v3.1 新增，**v3.2 已修**） | **SQL 类型名全集覆盖 diff**：sqlparser 0.62 枚举 116 成员 vs translator 原 74 臂 | 集合 diff（2026-09-22） | **已落码**：①INTERVAL → **原生 FieldType::Interval{leading_field, second_precision}**（field.rs 变体+PartialEq / translator 臂+IntervalFields 13 成员 slug / arrow_conv 正反向 → Interval(MonthDayNano) / bitcask 尺寸预估 1+16B / MCP 展示名 / arrow_conv 值构建（PG "N unit" 字面量解析→三元组，IntervalMonthDayNanoArray+NullBuffer））；②四同义词臂：RealUnsigned+Float32→F64、Bytes(None)→Bytes、CharLargeObject(None)→String；③④类维持显式拒绝。**测试契约同步**：两个"INTERVAL 应拒绝"旧断言换 TSVECTOR 锚定（translator.rs 测试 + lib.rs ddl 测试，注释注明 D11① 迁移）；3 新测试（time/interval/synonym）+2 断言（D4 微秒+Interval 反向）落 |
| **D2**（**v3.2 已修**） | DDL `TIME` → Timestamp | translator.rs 日期时间族 | **已落码**：`Dt::Time(_,_)` 独立臂 → `FieldType::Time`（TemporalKind::Time 写路径与 Time64(Microsecond) Arrow 出口早已就绪）；测试 test_type_map_time_not_timestamp 锚定（含 TIME(6)/TIMESTAMP/DATETIME 回归） |
| **D4**（**v3.2 已修**） | Timestamp Arrow 出口秒级 | arrow_conv 五处 | **已落码（比 v3.1 预估的三处多两处）**：schema 主臂、chunk→batch owned 路径、SharedI64 零拷贝路径、rows→batch chunk 臂（原 TimestampSecondArray，wide_schema 测试实锤 schema/array 不匹配抓出）、rows→batch CompactValue 臂（配 extended_types.rs 新增 `iso_ts_to_micros`，chrono timestamp_micros，亚秒不再丢失）——全部 `Timestamp(Microsecond, Some("+00:00"))` + `with_timezone_utc()`。测试：timestamp_arrow_maps_to_microsecond_utc 新增 + build_column 两测试契约更新（SecondArray→MicrosecondArray，chunk 测试值秒→微秒） |

### 4.2 DataFusion vs SQL 标准差异（**v3.3 已实测固化**——2026-09-22，`crates/pks-datafusion/tests/delegation_semantics.rs` 11 测试全绿锚定）

> ~~立项为实测清单~~ **已跑完**。每项一个测试钉死；DataFusion 升级若行为漂移，测试先红。

| 候选项 | 实测结论（DataFusion 47 + arrow 56，Cargo.lock 口径） | 裁决 |
|---|---|---|
| 整数除法语义 | `1/2 = 0`——**整除**（同 PG；`1.0/2 = 0.5` 浮点除并存） | **跟随**（SQL 标准未强制；与 PG 一致） |
| ORDER BY 默认 NULL 位置 | ASC 时 NULL 在**最后**（同 PG NULLS LAST） | **跟随** |
| 字符串截断函数边界行为 | substr 越界返回**空串不报错**；start=0 视作 1 | **跟随**（PG/MySQL 宽松派） |
| Decimal 精度溢出行为 | DECIMAL(38,0) 上界 +1 → **静默提升 Float64 且尾数丢失**（实测输出 99999999999999997748809823456034029569 ≠ 真 1e38+1） | **部分落地（BATCH-136，2026-10-24）**：字面量侧 cast 显式化改写器（`rewrite_decimal_overflow_literals`，≥38 位整数 + `::DECIMAL/NUMERIC` 形态 → `CAST(... AS DECIMAL(38,0))`）已挂 `PksSessionContext::sql` 改写链；**运算 coercion 拦截不可会话实现**——DF `DECIMAL(38)+Int` 需 precision 58 > 38 ⇒ fallthrough Float64 是上游语义（datafusion-expr-common binary.rs numerical_coercion，Spark 同款），SQL 文本层不可拦，升级为上游依赖（DF coercion 报错补丁/升级后重裁决）；钉定测试 s4_decimal_overflow 不动 |
| 时区函数面 | `AT TIME ZONE` 不报错但被 planner 改写为裸 now()——**函数面缺失** | D4 时区语义的 SQL 层载体待 pks-sql-compat UDF 补（P2） |
| **⑥ NaN 语义**（实测新增） | `NaN = NaN` 为 **true**、NaN > 任何有限值为 **true**——排序友好 NaN（同 PG"NaN 最大且自等"派，**反 IEEE**） | **跟随**（§3 委托清单原写"IEEE 语义"有误，v3.3 修正；PG 系用户预期一致） |
| **⑦ CAST 错误时机**（实测新增） | `CAST('abc' AS INT)` plan 期 Ok，错误在**执行期 collect** 抛出 | 文档化（惰性求值口径；PKS 层透传时保持"响亮"不吞错即可） |

---

## 5. Gap 清单（v3.0 重写——"写窄读宽"格局已变）

**v3.0 现状**：FieldType **17 变体**（+Vector{dim}）；TypedColumn 层变体已覆盖全部 25+ PHYS 与嵌套/向量。旧口径"SQL DDL 可达 11 种标量"已过时——translator 经 plan55 批次扩展后可达 16 种（+BIT/SET/YEAR/GEOMETRY/FIXED）。**gap 的重心从"逻辑类型缺失"移到"DDL 入口与写路径直通"**：

### 5.1 四层支持面矩阵（2026-09-22 实测）

| 能力 | 规格层（plan46） | 帧编解码层 | 值/逻辑层 | SQL DDL | JSON 行写 |
|---|---|---|---|---|---|
| 嵌套 LIST（enc 13） | ✅ | ✅ 读写闭环（build_v5_frame:807 递归 + 读臂:1673，深度 32 拒绝） | ✅ Array{t,len} + TypedColumn::List | ❌（D10） | ❌（D9） |
| 嵌套 STRUCT（enc 14） | ✅ | ✅ 读写闭环（:823/:824 + 读臂） | ✅ Struct{fields} | ❌（D10） | ❌（D9） |
| 向量 f32（enc 12） | ✅ | ✅ 读写闭环（try_vector_raw:2488 + 读臂:1669） | ✅ Vector{dim} + CompactValue 双形态 | ❌（D10） | ❌（D9） |
| 向量 f16/f8 量化 | ✅（§4.3.3 spec 全） | ❌ 未实装（pax_io_v5.rs:48"f32 平铺首版"） | — | — | — |
| 盘上 IVF（flags.bit1） | ✅（spec 全） | ⚠️ 半截：读侧只跳字节不消费（:1660-1666），写侧无置位调用方 | — | — | — |
| 时间/UUID 专属 PHYS | ✅ | ✅（typed_fixed_raw:183-194） | ✅ | ✅ | ❌（D7：落 I64(0)） |
| Decimal128 帧自描述 | ✅（v1.13/v1.14 scale 前置 + 读侧消歧） | ✅ | ✅ | ✅ | ⚠️（D6 字符串协议，Arrow 桥已转正） |

### 5.2 向量检索的真实架构（重要事实钉死）

**PKS 向量检索不靠盘上 IVF 跑**——plan46 v1.1 裁决"HNSW 不入格式（运行时内存索引，重启重建）"，实际实现 = `pks-vector` crate 运行时索引树（69 文件：HNSW/DiskANN/IVF-PQ/SQ 标量量化/turbo_quant/混合检索优化器/语义缓存/自适应路由），DSQP 操作面 VectorSearch/VectorRangeSearch/BatchVectorSearch/VectorMerge/VectorCompact/DedupVector 六个，SIFT1M e2e 在（feature `vector-search`）。盘上 VECTOR 帧是**数据载体**不是**索引载体**。因此 f16/f8 与盘上 IVF 未接**不挡检索功能**，挡的是：①存储减半（量化落盘）；②冷启动加速（盘上 IVF 免全扫重建 assignments）。这两项按 plan46 §8 排期在 batch-3 增量窗口，非本规格义务。

### 5.3 旧 gap 表剩余项（I4-U16/F32 等窄整型、网络/几何类型）

维持原三方案（A 保守 / B 扩展 / C Arrow 直通），但基线更新：**TypedColumn 层已就绪使方案 B 的成本大幅下降**（只扩 FieldType 门面 + 三段映射，值层零改）——方案 B 的天平比 v2.x 时更倾向可行。拍板时点不变：plan52 下一轮评审（batch-3 实测数据齐后）。

---

## 6. 类型修饰符

现有载体：`FieldDef`（field.rs:115-151）已实现——规格化声明如下：

| 修饰符 | 载体 | 语义 | 校验点 |
|---|---|---|---|
| `VARCHAR(n)` / `BINARY(n)` | `FieldDef.max_length: Option<usize>` | 超长 → LengthTruncation 风险检测 | 字段映射引擎（导入时） |
| `DECIMAL(p,s)` | `FieldType.Decimal{precision, scale}` | 精度标度入 schema；scale 落盘进帧（plan46 附录 C PHYS 9） | 建表 + 写入双检 |
| PRIMARY KEY | `FieldDef.primary_key` | 键来源规则（plan46 §4.2） | 建表 |
| NULL / NOT NULL | `FieldDef.nullable` | ⚠️ **serde default 与 Rust default 不一致**（JSON 缺省=必填，Rust 构造=可空，field.rs:343-347 已钉） | 保持现状，文档化该怪点 |
| INDEXED / ZONE_MAP / EMBED | `FieldDef.indexed/zone_map/embed` | 存储层旁车开关 | 建表 |
| SENSITIVE / HIDDEN | `FieldDef.sensitive/hidden` | 脱敏/隐藏（plan40 读路径钩子） | 查询出口 |

> 修饰符**不入盘**（schema 属性，非行数据）——与 plan46"格式不管 schema 修饰符"边界一致；嵌套 STRUCT 的字段级修饰符随 enc 14 字段名节只存名字，修饰符存 schema（batch-4 细化）。

---

## 7. 用户自定义类型

**当前裁决：不做**。理由：DataFusion UDF/UDAF 已覆盖"自定义函数"需求；自定义**类型**（UDT/DOMAIN）无真实负载证据（AUDIT-SOP"大改不定负载前提"）。保留本节为占位，触发条件 = plan52 竞争路线中出现明确 UDT 场景。

---

## 8. 实施路线（v3.0 更新——batch-1 已完成、冻结已发生的现实）

| 步骤 | 内容 | 依赖/状态 |
|---|---|---|
| **P0 ✅（v3.2 已落码，2026-09-22）** | ~~D2/D4/D11~~ 三项全修：D2 Time 臂 + D4 五处微秒+UTC + D11① Interval 原生变体全链 + D11② 四同义词臂。验证：7 crate check 零错、common 799/ sql-compat 199/ datafusion 587+101/ bitcask 1101 测试全绿（--test-threads=2） | 完成 |
| **P0 ✅（v3.3 已交付，2026-09-22）** | ~~§3 委托验证回归测试骨架~~ `delegation_semantics.rs` 11 测试全绿（§3 六项 + §4.2 五项实测固化） | 完成 |
| **P0 ✅（v3.4 已落码，2026-09-22）** | ~~D10~~ VECTOR/嵌套 DDL 入口 + ~~D9 第一/二路径~~（JSON 行写 + CompactValue 直写专属 TypedColumn 收口）。验证：sql-compat 205/sql-compat lib、storage pax_backend 561（含 D9 新 9 测试 + v5 落盘往返实锤）、common 799 全绿；根包 `cargo check --lib` 零错 | 完成 |
| **P1（batch-4 对口，缩窄）** | **D9 第二阶段**：ColKind 枚举扩变体 + ColAcc 收口 + decode_slow_path_field/rotation_cluster/fast_path 镜像同步——V2/V3 二进制载荷按 ColKind 宽度表解码存量数据，须带线格式版本门控（v3.4 第一阶段已消掉 D7 的"同列双 PHYS"主分叉：JSON 写与 CompactValue 写同落专属 PHYS） | batch-4 嵌套实现期（同一批动 pax_table_write.rs） |
| **P1（batch-4 前）** | §5.3 方案 A/B/C 拍板（plan52 下一轮评审）+ D3 JSON PHYS(24) 落盘核实 | plan52 |
| **P2** | f16/f8 量化落盘与盘上 IVF（plan46 §8 batch-3 增量窗口，非本规格义务，§5.2 已钉架构事实）+ 时区 UDF + Decimal 溢出纠正（与 D6 联动拍板） | batch-3/4 |
| **封卷** | ~~plan46 冻结时点~~ **已发生（v1.12）**——本规格 v3.0 为对账版，封卷时点改为：D9 第二阶段（ColKind 线格式耦合）随 batch-4 收口同步封卷；D10/D9 第一二路径已闭合 | batch-4 |

---

*文档版本：v3.4*
*创建日期：2026-09-19；v3.0 对账：2026-09-22；v3.4 落码：2026-09-22*
*定位声明：本规格不定义 DataFusion 已定义的语义——它是 PKS 类型流转的"适配层契约"，厚度来自映射表与偏离清单，不来自重新发明*

---

## 附录：审阅记录

### v3.4（2026-09-22，代码落账——D10 全修 + D9 两路径收口）

**改动面（2 crate + 1 测试契约迁移，check 零错 + 4 批测试全绿）**：

| 文件 | 改动 |
|---|---|
| `pks-sql-compat/translator.rs` | D10 三臂：`VECTOR(dim)` Custom 匹配（dim u16 域校验+错误面）+ `Dt::Array` 三括号形态递归映射（SquareBracket size→length）+ `Dt::Struct` 双括号形（匿名字段 col0/col1 占位）；测试 test_type_map_vector_array_struct_ddl（37/37 绿） |
| `pks-storage/pax_table_write.rs` | D9 ①JSON 路径（build_value_column）前置专属分派：build_typed_temporal_value_column / build_uuid_value_column / build_vector_value_column 三构建器；②CompactValue 路径（build_block_generic）：build_gen_col_temporal 产物+zone_map 升级专属变体、build_gen_col_vector/uuid 前置分派；D9 回归 9 测试（含 v5 落盘往返 + 存量 I64 块兼容） |
| `pax_table_write_raw_decode_tests.rs` | 契约迁移 1 处：temporal zone 断言 I64(17898)→Date(17898)（产物升级的自然结果，测试意图"zone 含正确 days"不变） |

**方法教训（落档）**：
1. **拍脑常量全部翻车**：测试首批 4 个日期常量（days/us/secs）全错——bash 算式 `23*3600000000` 按秒算成 us、epoch days 凭印象写——node Date.UTC 实证后才全对。"断言前先算真值"与"探针先跑"是同一铁律的两面。
2. **方言能力面必须探针实证**：裸 `array` 在 GenericDialect **文本层**就 parse 失败（"Expected: <"），映射层的 ArrayElemTypeDef::None 错误分支文本层根本到不了——探针把"文本层拒绝"与"AST 层拒绝"分开锚定后测试才立对。STRUCT 括号形/尖括形按方言分流（DuckDb vs Generic，supports_struct_literal 门）也是探针实锤，非文档推断。
3. **同事 WIP 红测试的三步判定法**：pks-storage 全量跑出 estimate_column_size_full_variant_matrix 红——①git diff 确认失败文件无本地改动（tiered_store 零 diff）；②失败输入 `(42,2)+(-7,0)` 正中 from_values.rs 同事未提交改动（145 行）新加的"混 scale 整列退化 null"行为；③改动与测试同源未对齐 = 同事 WIP 内部不自洽，非我引入，不动（修订者不替别人的 WIP 收尾，但要在终检报告里留痕）。
4. **SmallStr 容量边界写测试时撞上**：UUID 文本 36 字符 > 22B 内联上限，`SmallStr::new().unwrap()` 必 None panic——bitcask scan 物化长串产 CompactValue::String（堆串），测试改用 String 形态后绿。写测试时的载体选择要跟真实数据流形态走。

**D9 第二阶段边界（为何不全收）**：ColKind 枚举扩变体会波及 build_block_from_raw 的 V2/V3 二进制载荷解码（decode_slow_path_field 按 ColKind 宽度表裸读存量载荷——Date 存量是按 I64 的 8B 写的），rotation_cluster 提键镜像、fast_path 宽度预计算同耦合。这是线格式版本问题不是漏斗问题，须带版本门控随 batch-4 做；v3.4 已把无此耦合的两路径（值流直写）收口，"同列双 PHYS"主分叉已消。

### v3.3（2026-09-22，§3 骨架交付 + §4.2 实测收官）

**交付**：`crates/pks-datafusion/tests/delegation_semantics.rs`——11 测试（§3 六项委托语义 + §4.2 五项实测），裸 SessionContext + MemTable（验证被委托引擎本身，不掺 PKS 存储），全绿。

**实测反转两则（方法教训）**：
1. **探针输出串台**：`--nocapture` 并行跑探针时各测试输出交错，首轮把 decimal-overflow 的输出误读成 integer-division 的（得出 `1/2=0.5` 的错误结论）；**单测隔离重跑**实锤 `1/2=0` 整除。教训：探针阶段的结论必须隔离复现后才可固化——"禁止拍脑断言"同样禁止拍**串台的输出**断言。
2. **§3 委托清单自身有一处错的**：原表写"NaN/-0 比较语义 | DataFusion（IEEE 语义）"——实测是排序友好 NaN（NaN=NaN true、NaN 最大，同 PG 反 IEEE）。委托方文档复述委托方行为也会错，实测是唯一真相源（铁律 10 的变体：文档↔被委托引擎的偏差，自查查不出，只有跑才知道）。

**§4.2 裁决汇总**：5 项待实测 → 全部固化；新增⑥NaN、⑦CAST 错误时机两项。6 项跟随 + 1 项纠正候选（Decimal 静默溢出，与 D6 联动拍板）+ 1 项载体待补（时区 UDF，P2）。

### v3.2（2026-09-22，代码落账——D2/D4/D11 全修，用户拍板"无法转换就新编原生类型"）

**改动面（7 crate，check 零错 + 4 crate 测试全绿）**：

| 文件 | 改动 |
|---|---|
| `pks-common/entity/field.rs` | FieldType 新增 `Interval{leading_field, second_precision}` 变体 + PartialEq 臂 |
| `pks-common/entity/extended_types.rs` | 新增 `iso_ts_to_micros`（D4 配套，亚秒字面量不再丢失） |
| `pks-sql-compat/translator.rs` | D2 Time 臂 + D11② 四同义词臂 + D11① Interval 臂（IntervalFields 13 成员 slug 辅助） |
| `pks-datafusion/arrow_conv.rs` | D4 五处（schema/chunk owned/SharedI64/rows→batch chunk/rows→batch CompactValue）→ `Timestamp(Microsecond, "+00:00")` + `with_timezone_utc()`；Interval 正向（IntervalMonthDayNanoArray 值构建，PG 字面量解析）+ 反向臂；UInt32 fallback 测试契约更新（pre-existing 假红修复） |
| `pks-bitcask/insert.rs` | Interval 尺寸预估臂（1+16B，编译器揪出的连锁点） |
| `pks-mcp/admin/schema.rs` | Interval 展示名（编译器揪出的连锁点） |
| 测试 ×4 | translator 3 新（time/interval/synonym）+ 2 契约迁移（INTERVAL→TSVECTOR）；arrow_conv D4 新断言 + build_column 两测试值口径迁移 |

**方法教训（落档）**：
1. **枚举扩变体的编译器连锁排查法**：`cargo check` 从依赖叶子向根跑（common→sql-compat→datafusion→bitcask→executor/engine/mcp），non-exhaustive 报错即连锁点清单——本番共揪出 2 个文档盘点未覆盖的消费点（bitcask 尺寸/MCP 展示名）
2. **D4 实际改动 5 处而非预估 3 处**："值消费侧"要按数据流方向全查（chunk→batch 与 rows→batch 是两条独立装配链）——wide_schema 测试的 schema/array 不匹配报错正是第三处遗漏的探针，测试先行值回票价
3. **测试契约迁移注明理由**：两个"INTERVAL 应拒绝"断言（plan55 批次所立）换成 TSVECTOR 锚定同一"未映射=响亮报错"意图，不删测试只换探针——测试意图（契约）不变，被测对象随产品演进
4. **flaky 甄别**：bitcask gc_worker 时序测试首轮红次轮绿（1101/1101），判定 flaky 非 D11 引入（该测试与 FieldType 无交集）；不掩盖，落档留痕

### v3.1（2026-09-22，SQL 类型全集覆盖 diff——回答"关系型类型是否映射到位"）

**方法**：sqlparser 0.62 `DataType` 枚举 116 成员（本地 registry 源码提取）vs translator.rs 74 个映射臂，集合 diff（踩坑一次：CRLF 未清洗致首版 diff 全量假阳性，清洗后收敛为 42）。

**结论**：标准关系型类型**基本映射到位**（整数/浮点/定点/布尔/日期时间/字符串/二进制/枚举/JSON/UUID 全通），42 差额四类分账（§2.1a）：
- **真漏 1 个**：INTERVAL（SQL 标准类型）——D11①；
- **低垂果实 4 个**：Bytes/CharLargeObject/Float32/RealUnsigned（既有臂同语义纯漏）——D11②，与 D2 一并修共 6 行；
- **显式不补 ~20 个**：CH 方言族（UInt 系/Int128/256/LowCardinality 等）——PKS 非 CH 兼容目标，响亮报错即正确；
- **保持拒绝 ~17 个**：PG 全文检索（TsVector/TsQuery/Regclass）、方言误入（Trigger/Table/NamedTable）、结构待 D10（Map/Tuple/Union/Nested）——无引擎能力对应，拒绝正确。

### v3.0（2026-09-22，现实对账重写——发现"现实跑到计划前面"）

**触发**：用户问"改了好多版了，计划是否要调整"——盘点发现三处计划失效：①plan46 已 v1.12 冻结（§7.9 演练通过，pks-format 29 测试绿，13 项发现处置）且 batch-1 完成（120/120 迁移、v4 读臂已删）；②FieldType 已扩 17 变体（+Vector{dim}）、translator 已被 plan55 批次扩展（BIT/SET/YEAR/GEOMETRY/FIXED）；③嵌套/向量帧层读写已闭环（batch-4c-3 进行中，修订记录 v1.13/v1.14）。

**重盘内容**：
1. **§2.1**：translator 全集 16 种重列（+BIT→Bytes 事故注释/SET→Enum/YEAR→I64/GEOMETRY→WKB Bytes/FIXED→String）；VECTOR/ARRAY/STRUCT 落 `_ => Err` 显式成行
2. **§2.2**：+Vector{dim}→FixedSizeList(Float32,dim) 行（batch-3 已实装，值双形态兼容）+ 反向 List/Struct 递归推断两行
3. **§2.3 整节重写**：D7 核实结论三分层落账——值流层就绪/JSON 行写漏斗瓶颈/旋转路径就绪；同列双 PHYS 不构成损坏但 zone_map/附录 F 导出桥分叉
4. **§4.1**：D7 改判 P1（原"冻结前必须闭合"已过时）；新增 **D9**（ColKind 漏斗无 Vector/Array/Struct 分支）与 **D10**（VECTOR/嵌套 DDL 入口缺失，方案倾向 Custom 匹配先例）
5. **§5 重写**：四层支持面矩阵（规格/帧/值/DDL）+ 向量检索真实架构钉死（pks-vector 运行时索引树是检索真身，盘上 IVF 是半截字节跳过）+ 旧 gap 表收窄为 §5.3（方案 B 天平因 TypedColumn 就绪而改善）
6. **§8 路线重排**：封卷时点从"plan46 冻结时"改为"D2/D4/D9/D10 落账后随 batch-4 收口"
7. **plan46 版本行修复**：v1.11 漏更 → v1.14（附录 G 有 v1.13/v1.14 条目，头行未跟上——对账修正）

### v2.2（2026-09-19，吸收 DeepSeek 二轮审阅——三项全采纳，零糟糠）

1. **§4.2 补"DataFusion 时区函数面"候选项**（审阅问题 1，逻辑 gap 成立）：D4 说"时区函数面归 §4.2 实测后定"，但 §4.2 原表无对应行——待定项无处落地。已补行并标注其为 D4 的落地载体
2. **§3.1 第三条表述修正**（审阅问题 2，表述成立）："UDF 随 §3 全表回归"把例外面误归委托清单——改为"§3 委托回归 + UDF 自有模块测试"双重验证，语义归位
3. **§5 方案 C 补 plan46 附录 F 引用**（审阅问题 3，可选采纳）：窄类型 Arrow 映射即附录 F，显式引用闭合跨文档链接

**同轮提醒的处理**："plan46 v1.11 应尽快提交"——采纳为用户决策项：仓库当前有大量同事 WIP 文件（git status 多处 M），提交须**只 add plan46/plan54 两个文件做精确提交**，时机由用户拍板（提交纪律：用户要求才 commit）。

### v2.1（2026-09-19，吸收 DeepSeek 审阅报告——举一反三，吸精弃粕）

**采纳 4 项**：
1. **§2.1 Decimal 值域写死**（审阅 3.5）：p≤38、s≤p 越界响亮报错，对齐 plan46 附录 C PHYS 9 v1.11——"DECIMAL(50,2) 会怎样"从未定义变为明确拒绝
2. **§4.1 D4 补时区语义声明**（审阅 3.3）：FieldType 不增 TZ 变体、盘上恒 UTC（plan46 口径）、时区转换归 SQL 层函数——具体函数面归 §4.2 实测后定，不预填
3. **§3.1 自定义 UDF 契约**（审阅 3.4）：pks-sql-compat UDF 是委托清单的例外面——行为模块测试锚定 + 输出类型必须走 §2.4 反向映射 + 升级随 §3 回归
4. **§3.3 collation 扩展点显式声明**（审阅 3.2）：当前仅 byte-wise，中文/Unicode collation 不支持是 DataFusion 上游边界，PKS 不造 collation 引擎；如需差异化走 UDF 层——封存"未定义"状态为"已声明的能力边界"

**轻量采纳 1 项**：
5. **§5 方案 B 拍板时点**（审阅 3.6）：明确 = plan52 下一轮评审（batch-3 实测数据齐后），不再是悬空依赖

**驳回 1 项（带证据）**：
6. **"plan46 v1.11 是否存在"**（审阅 3.1）：伪问题——v1.11 为本会话亲手写入（文件头 v1.11 + §4.7 + 附录 D/E/F 实测在盘）；DeepSeek 读到的是 git 提交 1bf673cb（v1.10 封卷），**v1.11 修改尚在工作区未提交**——这正是它信息滞后的原因。教训：外部审阅基于 git 快照时，工作区领先提交的部分会"消失"，审阅请求应附当前版本号。

**审阅确认无需动作**：D7 阻断定性、D2/D4 缺陷定性、定位评价、待办分级——与我方既有判断一致，账已在。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`ab029e692`（Batch 1 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-bitcask/src/bitcask_backend/insert/mod.rs:2`
  - `crates/pks-bitcask/src/bitcask_backend/update/txn_deep_tests.rs:2`
  - `crates/pks-bitcask/src/bitcask_backend/update/update_deep_tests.rs:2`
- **登记册 note**：代码实证：`crates/pks-common/src/entity/field.rs` 定义 `enum FieldType` 类型系统核心（agent 代码交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）


## D9 第二阶段设计稿：ColKind 扩变体的线格式版本门控（2026-10-23 新增，batch-4 嵌套实现期执行）

> 状态：**设计稿（未实施）**。用户拍板"1,2,3,4 一起做"批中产出——D9 第二阶段
> 本体仍随 batch-4 嵌套期做（本稿不提前动代码），但把"枚举扩变体须带线格式
> 版本门控"从一句挂账落成可执行方案，消除嵌套期的设计悬空。
> 全部锚点 2026-10-23 实定位；行号引用前重锚。

### D9-§1 现状事实（2026-10-23 实证）

| 事实 | 锚点 |
|---|---|
| `ColKind` 仅 4 变体（I64/F64/Bool/Str），`from_field_type` 把 Date/Time/Timestamp/Uuid/Serial 全归 `I64`、Decimal/Json/Array/Struct 归 `Str` | `pax_table_write/mod.rs:47-96`（旧引用 `pax_table_write.rs:77-94` 已随 2026-09-26 拆分失效） |
| 第一/二写路径已产专属 TypedColumn（v3.4 落码），但 **ColKind 层仍是 4 变体**——`from_field_type` 的 `_ => I64` 兜底在 | 分派发生在 `build_value_column`/`build_block_generic` 前置层，ColKind 本身未扩 |
| raw 字节路径按 ColKind 宽度表解 V2/V3 载荷：`build_block_from_raw(rows, names, types, tagged)` 单遍扫描，`ColAcc` 4 变体累积 | `pax_table_write/raw_build.rs:65-130`（V2=tagged+XOR，V3=raw LE，由调用方二选一） |
| V2/V3 调用方 = `recluster.rs:77,94`（重排路径读旧块字节 → 重建块） | 存量盘上 Date 列载荷 = **8B I64 宽度**写的（第一/二路径升级前落盘的块） |
| 慢路径 `decode_slow_path_field` 同样 match 4 变体 | `pax_table_write/decode_slow.rs:6-21` |
| rotation_cluster 提键器**镜像** ColKind 宽度表 walk 载荷（注释级格式契约） | `rotation_cluster.rs:12-23,91-94` |
| v5 帧写侧专属车道已就绪：`typed_fixed_raw`（pax_io/encoders.rs:40）+ `PHYS_DATE/TIME/TIMESTAMP` 等 PHYS 标签（pax_io_v5/lanes.rs:24） | v5 落盘往返已在 v3.4 实锤 |
| 表级版本字节存在：v5 头 40B 含 `[magic][version=5]`，读侧校验 | `pax_io_v5/header.rs:52-92` |

### D9-§2 核心矛盾（为什么必须版本门控）

ColKind 扩变体（如 `Date`/`Time`/`Timestamp`/`Uuid` 独立变体）后，`build_block_from_raw`
的宽度表与 `rotation_cluster` 的提键镜像会**同时改变对同一字节流的解读**：

- 存量块（旧写路径落的盘）：Date 字段在行内载荷里是 **8B 小端整数**（I64 宽度）；
- 新写路径落的块：若 ColKind::Date 选择更窄宽度（如 Date=i32 days）或不同编码，
  同一张表的**新旧块字节布局分叉**。

recluster/rotation 在**同一张表**上混合触碰新旧块（重排范围跨代），无版本信息
就无法按块选对解码器——读错宽度 = 静默数据损坏（非报错）。

### D9-§3 方案：块级格式版本戳（随 batch-4 实施）

**门控粒度选块级而非表级**：同一表的新块由新路径写、旧块停留在盘上，块级才能
精确表达"这块是谁写的"。

1. **块头扩展**：PaxBlock 序列化头增加 `col_format_version: u8`（0=legacy 即现状
   4 变体宽度表，1=typed 即扩变体后宽度表）。v5 帧侧借 `header.rs` 的 version
   字段自然承载（>5 即 typed）；V2/V3 行内载荷路径在块头元数据区补 1 字节。
2. **写侧**：ColKind 扩变体只对**新块**生效——`build_value_column`/`build_block_generic`
   落 `col_format_version=1`；存量重排路径（recluster/rotation）读旧块时按块头
   版本选宽度表，重建出的新块统一落版本 1（重排即升级，摊还迁移）。
3. **读侧**：`decode_slow_path_field` / 提键器 walk 前先读版本字节，双宽度表
   并存（legacy 4 变体 / typed N 变体），版本未知 → 拒绝该块并报错（fail-fast，
   不猜）。
4. **兼容矩阵**：v3.4 已保证"读侧 typed_get_compact 按 TypedColumn 变体分派，
   存量 I64(0) 块照读"——本方案把同样的双向兼容下沉到 raw 字节路径与提键器。

### D9-§4 实施清单（batch-4 嵌套期一并做，预估 2~3 天）

1. ColKind 扩 `Date/Time/Timestamp/Uuid` 变体 + `ColAcc` 对应臂
   （`pax_table_write/mod.rs`）；
2. `build_block_from_raw` 双宽度表 + 块头版本戳读写（`raw_build.rs`）；
3. `decode_slow_path_field` 版本分派（`decode_slow.rs`）；
4. `rotation_cluster.rs` 提键器镜像同步（**最高风险点**——注释级契约，改错即
   静默错键，须块级版本断言测试钉死）；
5. recluster 混代测试：旧版本块 + 新版本块同表，重排后行数守恒 + 逐行值等价
   （回读比对，非 count）；
6. v5 帧侧 version>5 门控（`header.rs` 读侧 + `lanes.rs` 车道选择）。

### D9-§5 与嵌套期的接口

嵌套 LIST/STRUCT（enc 13/14）落在 ColKind::Str 车道（现状）或独立变体（若 batch-4
选择扩）——本方案的版本戳机制对两者透明：嵌套列无论走哪个车道，块级版本戳
保证旧代码不误读新块。嵌套期只需保证：新变体（若有）纳入 typed 宽度表 + 版本
号递增纪律（一次 batch 递增一位，不做多版本跳跃）。
