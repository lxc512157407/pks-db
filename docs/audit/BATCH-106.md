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

## 五、修复方向（已实施，2026-10-21）

- **执行器单点归一化**（`crates/pks-executor/src/utils.rs`）：新增
  `normalize_dotted_filter_keys`，在 `extract_table_filters` 入口把
  `表.列` 键按 entity_graph 表前缀归一回多表格式 `{表: {列: 条件}}`，
  与已存在的同表对象合并。三个判别条件：
  1. 前缀是已注册实体表；
  2. 前缀不是**当前表**字段名（D6 嵌套 JSON 路径优先，`address.city`
     保留原串交存储层按嵌套路径求值）；
  3. 前缀/字段部分非空。
- **JOIN 触发面**：`detect_join_tables` 识别点号前缀——只按关联表过滤、
  不投影目标表时也触发 JOIN（半连接语义；一对多行膨胀符合文档 §3.2 声明）。
- **DML 路径边界**：DELETE/UPDATE 也走 `extract_table_filters`。归一化后
  点号过滤对主表解析为空 → 命中 `delete.rs` / `update_main.rs` 的空过滤护栏
  （fail-closed 显式报错），不会误删/误改全表（修复前是"静默删 0 行"）；
  回归用例见 join 驱动 `delete_with_dotted_filter_fails_closed` /
  `update_with_dotted_filter_fails_closed`。
- **范围说明**：逻辑运算符（`$or/$and/$not/$nor`）**内部**的点号键未做
  表级拆分——扁平模型下"跨表 OR"无可表达语义，顶层 AND 是文档示例形态；
  该限制已在代码注释注明。
- **顺带修正过期测试**：`tests/executor_utils_tests.rs` 的
  `extract_filters_excludes_dollar_prefixed_keys`（2026-09-20 遗留）断言
  过滤掉 `$or`，与 2026-10-03 逻辑键保留修复冲突（utils.rs 单测已断言
  保留）→ 改为 `$or` 保留 + `$req` 排除。

## 六、验证（2026-10-21）

- `pks-executor --lib utils_tests`：8/8（新增 4 条归一化用例：主/目标表、
  嵌套 JSON 不拆、同表对象合并）。
- `join_autoinfer_dualpath_tests`：**10/10**（点号过滤用例去 `#[ignore]`
  转正；新增"仅过滤触发 JOIN"半连接用例；DELETE/UPDATE fail-closed 边界；
  A=DSQP 图 JOIN / B=SQL JOIN(DF) 双侧与构造期望一致）。
- `executor_utils_tests`：21/21；`aggregate`/`delete` 模块单测 38/43 全绿；
  `cargo check --lib` 0 error。

## 七、附注

- 多表 filters 格式工作正常 → 缺陷在"文档格式 → 内部格式"的归一化缺失，
  不在 join 执行器本体。
- 同批驱动已验证的绿面：INNER 单跳、主表过滤、目标过滤（多表格式）、
  LEFT JOIN 孤儿行 + NULL、多跳 users→orders→items、无关联路径显式报错。
