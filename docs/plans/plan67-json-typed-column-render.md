# plan67 — json/jsonb 列型镜像：列型保真 + 读出口双渲染分叉

> 状态：**设计稿（未实施，不动代码）**。本文只钉方案，等解锁窗口。
> v1（2026-10-23）：初稿——14 条受影响清单、根因链三锚、方案对比 A/B/C、开放点 R1、分阶段实施与回归面。
> 受影响锚：`target/slt-ledger-b125/slt-ledger-latest.md`（2026-10-23，806/890=90.6% 时点）。

## 1. 背景与受影响清单（14 条）

json lane 独立面收官后（plan65 S25 合账 808/890），剩余 result_mismatch 中最大同根簇 = **列型镜像 14 条**：

- **json.slt 5 条**（:463/:482/:487/:497/:502）：`test_json`（`json` 型列，json.slt:411 建表）`->`/`->>` 取**容器子值**——PG 期望原文紧凑形态 `[[1,2,3]]`，我方输出 jsonb 风格 `[[1, 2, 3]]`。
- **jsonb.slt 9 条**（:2991/:2996/:3001 及同簇）：`nestjsonb (j jsonb)`（jsonb.slt:2972 建表）`select *` **整行输出**——PG 期望 jsonb 归一渲染（带空格 `{"a": [["b", {"x": 1}], ...`），我方紧凑透传。

两簇期望差**方向相反**（json 型期望紧凑我方给空格；jsonb 型期望空格我方给紧凑）——同一个根：**读出口不知道列的声明类型**。这也解释了为何 BATCH-122/125 反复撞到"裸列无型标记"却只能绕行：信息在建表时刻就没了。

## 2. 根因链（三处锚点，2026-10-23 亲核）

1. **建表期折叠**：`crates/pks-sql-compat/src/translator/type_map.rs:121`（HEAD 与工作区同号）`Dt::JSON | Dt::JSONB => FieldType::String`——json/jsonb 声明在 CREATE TABLE 时刻合并为 String，列型信息自此不存在。注释出处 plans/1 §1.1"Json→Utf8"——**存储统一按文本存的决策本身没错，错在连"曾经声明过什么"也丢了**。
2. **表达式层默认**：`crates/pks-datafusion/src/router/df_jsonop.rs:1327` `left_is_json_typed` 只认 `Cast{JSON}`/`TypedString(JSON)`，裸列引用恒 false → `->`/`->>` 容器子值一律走 jsonb 风格渲染（json.slt 5 条错空格的直接原因）。
3. **行渲染透传**：`crates/pks-datafusion/src/arrow_conv/to_json.rs:133`（工作区号，脏文件）`record_batches_to_rows` → `array_value_to_json` 对 Utf8 列原样透传，无归一渲染步骤（nestjsonb 紧凑输出的直接原因）。

**存储形态实证**：b125 台账 jsonb.slt:2996 got 为紧凑文本 → 写入侧未归一，存储保持 INSERT 字面量原样（PG 对 jsonb 是解析后归一存）。

## 3. PG 语义对表（渲染口径）

| 列型 | PG 存储 | PG 输出口径 | 本例 |
|---|---|---|---|
| json | 原文 | 原文保真（空白/重复键原样） | `[[1,2,3]]` 紧凑 = INSERT 原样 |
| jsonb | 解析归一 | 归一渲染（`,`/`:` 后空格、去重去空白） | `{"a": [["b", {"x": 1}], ...` 带空格 |

我方存储统一原文：json 型天然达标；jsonb 型靠读出口补归一渲染。

## 4. 关键决策

- **D1 读出口分叉，不动存储不动写入**：存储继续原文字节，差异全部在读出两个出口（§2 锚 2/3）闭合。理由：存量数据零迁移；写入路径是同事 S23/S25 收中面，零依赖。
- **D2 列型保真走 FieldType 新变体**（方案 A）：`FieldType::Jsonb`，存储编码与 String 同槽（Utf8），仅作声明标记。

## 5. 方案对比

| 方案 | 做法 | 优劣 |
|---|---|---|
| **A（推荐）** | `FieldType::Jsonb` 新变体：field.rs 枚举 + serde（`rename_all="lowercase"` 自动得 `"jsonb"`）+ type_map.rs:121 拆开（`Dt::JSON→String` 保原语义、`Dt::JSONB→Jsonb`） | 穷尽 match 由编译器逐点带路（FieldType 已有 `Decimal{..}`/`Enum{..}` 数据载变体先例）；旧表反序列化得 String → 行为不变 |
| B fallback | 旁路登记表（domains.rs 式 `(table,column)→json\|jsonb`） | 不动枚举，但 DROP/ALTER 生命周期自管 + 查询期多一次查找；可挂 route.rs 既有 type_registry 通道 |
| C | Arrow field metadata（建表注册时给 Utf8 field 挂 `x-pks-json-type`） | 不动枚举，但挂载点在 route.rs 建表注册（同事在途核心面），读出侧取 metadata 通路分散 |

## 6. 关键开放点 R1：df_jsonop 文本层如何拿到列型

`left_is_json_typed` 扩裸列判定的前提是改写期知道列型。候选通道（**解锁后第一件事 = 30 分钟 spike 定通道**，未定前不动 df_jsonop）：

- (a) 改写函数若已持 SessionContext → 查 schema 取列型；
- (b) 渲染决策下沉为 DF UDF，plan 期经 input field metadata 分叉（依赖方案 C 的 metadata）；
- (c) db 侧列型缓存（与方案 B 合流），改写期经 db 句柄查。

## 7. 分阶段实施（解锁后）

- **S1 spike**：R1 定通道（半天内）。
- **S2 保真**：field.rs `Jsonb` 变体 + type_map.rs:121 拆映射 + arrow_conv/存储编码穷尽 match 补臂（Jsonb ≡ String 槽）。
- **S3 行渲染分叉**：to_json.rs 出口按列型二分（jsonb→归一渲染，复用 `pks-sql-compat/src/jsonb_functions.rs` 主件口径；json/String→现状）。nestjsonb 6 条应闭合。
- **S4 表达式分叉**：`left_is_json_typed` 扩裸列（经 R1 通道），json 型容器子值走原文/紧凑渲染。json.slt 5 条应闭合。
- **S5 对拍**：json/jsonb 两文件改动前后双台账 diff，**594+212 存量 pass 零回归为硬门**；+14 入账后水位 806→**820/890（92.1%）**。

## 8. 风险与回归面

- **R-1 存量翻面**：S3 给 jsonb 列加空格渲染，凡"期望恰好紧凑"的存量 pass 会翻——S5 对拍门就是抓这个的；若成批翻车，收紧为"仅容器顶层渲染归一"逐步放开。
- **R-2 旧表语义**：变更前建的 jsonb 表（存储为 String）行为保持现状（紧凑），文档声明不迁移。
- **R-3 依赖同事在途面**（2026-10-23 核）：`type_map.rs`/`to_json.rs`/`session.rs`/`route.rs` 脏（同事重排+序列批），落库前不动；`field.rs`/`df_jsonop.rs`/`domains.rs` 已干净，S2 可先行备料，合并顺序仍按 S2→S3→S4。同事 type_map 在途改动经 diff 核验为同映射行级重排（`Dt::JSON | Dt::JSONB => FieldType::String` 语义未变），**与本设计不撞车**。
