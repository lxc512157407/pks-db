# BATCH-106：DSQP 文档中的点号跨表 filters 被静默丢弃——JOIN 返回空集

> 2026-10-21。plan66 S3 `join_autoinfer` 双通道驱动首跑（
> `tests/join_autoinfer_dualpath_tests.rs`）发现。证据用例
> `join_with_dotted_target_filter_documented_format`（当前 `#[ignore]`，修复后
> 去掉 ignore 即回归门禁）。

## 一、文档承诺

`docs/dsqp.md` §3.3 明确 filters 的点号跨表语法（唯一格式）：

```
filters 永远是扁平对象，只有一种格式：
  {"age": {">": 20}}              → 主表字段（不写表名前缀）
  {"orders.status": "completed"}  → 跨表字段（点号前缀指定表名）
```

自动推断路径同样承诺：裸字段在主表不存在时，Entity Graph 推断为
`{"orders.status": ...}` 并执行 JOIN。§5.7 把"自动 JOIN"列为 DSQP 核心能力。

## 二、实测（证据）

请求（内部 `DsqpRequest`，即 MCP 层产出的字段形态）：

```json
{"table": "users",
 "fields": {"users": ["name"], "orders": ["id", "amount"]},
 "filters": {"orders.amount": {"$gte": 100}}}
```

- 期望（文档语义）：`[alice,10,100]`、`[alice,11,250]` 共 2 行；
- 实测：**0 行**（`status: success`，静默空集）；
- 对照：同语义多表格式 `filters: {"orders": {"amount": {"$gte": 100}}}`
  返回正确的 2 行（同文件
  `join_with_target_table_filter_multi_table_format` 绿）。

## 三、根因链（file:line）

1. **协议层不拆分点号键**：`pks-mcp/src/server/tools_translate.rs`
   `translate_filters` 只把数学运算符（`>`/`>=`…）翻译成 `$gt`/`$gte`，
   不拆分 `表.列`；`tools_request.rs` 的 D7 裸字段推断也只把裸字段改写成
   `表.列` 形态，未转成多表映射。
2. **执行器只认两种格式**：`crates/pks-executor/src/utils.rs:extract_table_filters`
   分支 1 `filters.get(table) → 对象`（多表格式），分支 2 裸字段单表格式；
   点号键在两个分支中均按**字面字段名**保留。
3. **主表扫描被未知字段判否**：`scan_main_table_filtered` 调
   `extract_table_filters(&req.filters, &req.table)` → 得到
   `{"orders.amount": {"$gte":100}}` → 存储层对象过滤器对缺失字段按 SQL
   语义返回 false（A-82-5 修复语义）→ **主表所有行被滤除** → JOIN 空集。
4. 目标表侧同型：点号键也会被带入目标扫描（本例因主表先全灭而不可见）；
   若把点号条件挂在过滤器下推面还会影响 FFX 位图预过滤。

## 四、影响

🔴 **静默错答案**：文档化的跨表过滤（含自动推断路径）返回 `success` +
0 行，调用方无法区分"没有匹配数据"与"过滤被丢弃"。AI 面（本特性的目标
用户）尤其危险——返回空集会诱导模型改写查询或错误降级。

## 五、修复方向（待做）

- **首选**：在构造 `DsqpRequest` 前把 `表.列` 键按 Entity Graph 拆成执行器
  原生多表格式 `{表: {列: 条件}}`（`translate_filters` 或
  `tools_request.rs` 的归一化步）；`$or/$and/$not` 内层递归同规则；表前缀
  无法解析时 fail-closed（返回 FIELD_NOT_FOUND 风格错误，而非静默）。
- **备选**：`extract_table_filters` 识别点号键——需与 D6 的嵌套 JSON object
  判别共存（`parse_select` 已有 `main_object_fields` 先例，可复用）。
- **回归**：`join_with_dotted_target_filter_documented_format` 去 ignore；
  BATCH-104 的差分语料机制不覆盖此面（DSQP 文档契约，非 SQL 面）。

## 六、附注

- 多表 filters 格式工作正常 → 缺陷在"文档格式 → 内部格式"的归一化缺失，
  不在 join 执行器本体。
- 同批驱动已验证的绿面：INNER 单跳、主表过滤、目标过滤（多表格式）、
  LEFT JOIN 孤儿行 + NULL、多跳 users→orders→items、无关联路径显式报错。
