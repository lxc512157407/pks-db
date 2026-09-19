# plan54：PKS 类型系统规格（类型适配层）

> 版本：v2.2（吸收 DeepSeek 二轮审阅：§4.2 补时区函数面候选项 / §3.1 UDF 升级联动表述修正 / §5 方案 C 补附录 F 引用——三项全采纳，审阅零糟糠）
> 状态：**文档层完成，可随 plan46 同步封卷；剩余待办全部为代码项（D2/D4 修复、D7 核实、§3 回归测试）**
> 定位：plan46 的下游规格——plan46 管"盘上字节"，本规格管"类型在引擎内的流转与委托"
> 前置依赖：plan46 §4.7.3 边界声明 + 附录 C/D/E/F（v1.11 已定死，本规格的稳定对接面）
> 设计总原则（用户拍板 2026-09-19）：**站在 sqlparser + DataFusion 肩膀上，不重复造轮子**

---

## 目录

1. [定位与边界](#1-定位与边界)
2. [三段映射（PKS 责任层）](#2-三段映射pks-责任层)
3. [委托语义清单（= DataFusion 行为）](#3-委托语义清单-datafusion-行为)
4. [偏离清单](#4-偏离清单)
5. [Gap 清单（写窄读宽）](#5-gap-清单写窄读宽)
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

| sqlparser DataType 族 | FieldType | 备注 |
|---|---|---|
| INT/INTEGER/INT2-8/BIGINT/SMALLINT/MEDIUMINT（含全部 Unsigned 变体） | `I64` | **整数族归一**（含无符号→有符号，§4.1 D1） |
| FLOAT/FLOAT4/8/DOUBLE/REAL/DOUBLE PRECISION | `F64` | 浮点族归一 |
| DECIMAL/NUMERIC/DEC/BigNumeric | `Decimal{p,s}` | 无参默认 {38,0}（translator.rs:119）；**值域 1≤p≤38、0≤s≤p，越界（如 DECIMAL(50,2)）建表响亮报错——对齐 plan46 附录 C PHYS 9 v1.11 值域** |
| BOOLEAN/BOOL | `Bool` | — |
| DATE | `Date` | — |
| TIMESTAMP/TimestampNtz/DATETIME/**TIME** | `Timestamp` | ⚠️ **TIME 也归 Timestamp**（§4.1 D2 修复项） |
| VARCHAR/NVARCHAR/CHAR/TEXT 族/CLOB | `String` | — |
| BLOB/BINARY/VARBINARY/BYTEA 族 | `Bytes` | — |
| ENUM(...) | `Enum{values}` | MySQL/CH 风格 |
| JSON/JSONB | `String` | ⚠️ 非 `Json` 变体（§4.1 D3 裁决项） |
| UUID | `Uuid` | — |
| 其他 | **响亮报错** | 指引走 DSQP schema API（translator.rs:107） |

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
| Timestamp | **Timestamp(Second, None)** | ⚠️ 秒级精度（§4.1 D4 修复项——与 plan46 微秒口径矛盾） |
| Decimal{p,s} | Decimal128(p, s) | — |
| Array{t,len} | List(元素类型) | 长度约束不入 Arrow |
| Struct{fields} | Struct(子字段) | — |
| Uuid | FixedSizeBinary(16) | — |

> 本段同时是 `PksTableProvider`（DataFusion 数据源，pks_provider.rs:88）的 schema 出口——DataFusion 拿到 Arrow 类型后，一切执行语义自动接管（§3）。

### 2.3 第三段：FieldType → ColKind → PHYS（落盘）

实现：`crates/pks-storage/src/pax_backend/pax_table_write.rs:77`（`ColKind::from_field_type`）+ `pax_io.rs:72`（PHYS 常量）

| FieldType | ColKind（写路径 4 类） | 落盘 PHYS |
|---|---|---|
| I64 / Serial / Date / Time / Timestamp / Uuid | `I64` | I64(0)——⚠️ 时间/UUID 是否走专属 PHYS（DATE 5/TIME 6/TIMESTAMP 7/UUID 18）**待 batch-1 核实**（§4.1 D7） |
| F64 | `F64` | F64(1) |
| Bool | `Bool` | BOOL(8) |
| String / Bytes / Json / Enum / Array / Struct / **Decimal** | `Str` | STR(10)——**Decimal 走字符串协议**（§4.1 D6，事故记录已钉） |

> **写窄读宽**：写路径 ColKind 仅 4 类，而读侧（type_detection/CSV 导入）可产出全部 25 个 PHYS。宽 PHYS 的写入入口 = DSQP schema API，SQL DDL 未接——gap 详单见 §5。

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
| NaN/-0 比较语义 | DataFusion（IEEE 语义） | 回归测试 |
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
| D7 | **待核实**：时间/UUID 落盘 PHYS 是 I64(0) 还是专属 PHYS（5/6/7/18）——写路径 ColKind::I64 指向 I64，但 plan46 附录 C 定义了专属 PHYS | pax_table_write.rs:91 + pax_io.rs:77-79 | **batch-1 核实项**：若实际落 I64(0)，要么写侧改走专属 PHYS，要么 plan46 附录 C 收窄 PHYS 5-7/18 的适用声明——**格式冻结前必须闭合** |
| D8 | FieldType 无 IPv4/IPv6/MAC/POINT/RECT/I4-U16/F32/U32 逻辑类型（PHYS 有） | field.rs:6-62 vs pax_io.rs:72-98 | **进 §5 gap 清单** |

### 4.2 DataFusion vs SQL 标准差异（待实测，禁止拍脑斷言）

> 立项为实测清单——每项跑一个最小 DataFusion 会话记录行为，再逐条裁决"跟随/纠正"。**未经实测前本表为空，不预填传闻**。

| 候选项 | 状态 |
|---|---|
| 整数除法语义（`1/2` 整除 vs 浮点） | 待实测 |
| ORDER BY 默认 NULL 位置 | 待实测 |
| 字符串截断函数边界行为 | 待实测 |
| Decimal 精度溢出行为 | 待实测 |
| DataFusion 时区函数面（AT TIME ZONE / TZ 转换）——D4 时区语义的落地载体 | 待实测 |

裁决准则（用户拍板）：偏离 SQL 标准 **且** 伤害正确性 → 纠正（wrapper 层）；偏离但属实现定义自由度 → 跟随并文档化。

---

## 5. Gap 清单（写窄读宽）

**现状**：FieldType 16 变体（SQL DDL 可达 11 种标量 + 3 种复合）vs PHYS 26 个——以下 PHYS 有存储/读侧能力，但无逻辑类型、SQL DDL 不可达：

| PHYS | 现状 | 可达入口 |
|---|---|---|
| I4/I8/I16/I32/U8/U16/U32 | 无 FieldType 对应 | type_detection（CSV 导入探测） |
| F32 | 同上 | 同上 |
| U64 | 同上 | 同上 |
| IPv4/IPv6/MAC | 同上 | 同上 |
| POINT/RECT | 同上 | DSQP schema API |
| NESTED(25) | batch-4 落地 | batch-4（嵌套帧 + 逻辑类型同步扩展） |

**处置决策点（待拍板，不预设结论）**：

- **方案 A（保守）**：FieldType 保持 16 变体，宽 PHYS 走 DSQP schema API——SQL 层继续窄，存储层宽；优点零改动，缺点 SQL 用户摸不到窄类型
- **方案 B（扩展）**：FieldType 增 IPv4/IPv6/MAC/POINT/RECT 变体 + DDL 映射——与 plan52 竞争定位（空间/网络数据类型）联动；成本 = FieldType 枚举扩展 + 三段映射表全链更新
- **方案 C（Arrow 直通）**：不扩 FieldType，DSQP `data_arrow` 旁路直接携带窄类型 RecordBatch——存储写宽 PHYS，SQL 层只见 I64/Str 视图（窄类型 Arrow 映射 = plan46 附录 F，本规格不重复定义）

> 建议：batch-4 前维持方案 A（不阻塞主线）；方案 B 与 plan52 的非对称竞争路线合并拍板——**拍板时点 = plan52（competitive-gap-remediation，已立项入库）下一轮评审，计划在 batch-3 实测数据齐后**；嵌套（batch-4）必须走 FieldType 扩展（Array/Struct 变体已预留）。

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

## 8. 实施路线

| 步骤 | 内容 | 依赖 |
|---|---|---|
| **P0（随下一个代码 PR）** | D2 修复（TIME→FieldType::Time，一行）+ D4 修复（Timestamp→Arrow Microsecond+UTC）+ §3 委托验证回归测试骨架 | 无 |
| **P0（batch-1 核实项）** | D7：时间/UUID 落盘 PHYS 核实与闭合（格式冻结前必须） | batch-1 |
| **P1（batch-4 前）** | §5 gap 处置拍板（方案 A/B/C）+ D3 的 JSON PHYS(24) 落盘核实 | plan52 联动 |
| **P1（batch-4）** | 嵌套 SQL 语法章（`->`/`[]` 存取）——对真实帧行为写 | plan46 batch-4 |
| **P2** | §4.2 实测清单跑完 + 嵌套 FieldType 扩展（Array/Struct 变体已预留） | batch-4 实现 |
| **封卷** | plan46 冻结时点 = 本规格同步封卷（D1-D8 裁决全部落账） | plan46 §7.9 通过 |

---

*文档版本：v2.1*
*创建日期：2026-09-19*
*定位声明：本规格不定义 DataFusion 已定义的语义——它是 PKS 类型流转的"适配层契约"，厚度来自映射表与偏离清单，不来自重新发明*

---

## 附录：审阅记录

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
