# BATCH-113：PG 参数类型真推断（entity_graph 列类型）——BATCH-111 遗留收尾

> 2026-10-21。BATCH-111 §一.2 留下的边界：字符串列参数化 `name = $1`
> （对端无字面量提示）按 INT8 缺省申报，真实驱动绑 `&str` 直接被拒
>（`&str::accepts(INT8) == false`）。

## 一、实现（`handlers/prepared.rs`）

`PksQueryParser` 增加 `db: Arc<PksDb>`（`query_parser()` 构造时传入），
`get_parameter_types` → `fill_param_types_from_ast(types, skeleton, Some(&db))`
三级推断：

1. **列类型真推断**（本批）：`<col> OP $N` 的对端是裸标识符 → 从语句的
   FROM/UPDATE/DELETE 目标表收集表名 → `db.entity_graph_handle()` 查列类型
   → PG OID。映射与 pg_catalog `field_type_oid` 同口径：I64→INT8、
   F64→FLOAT8、Bool→BOOL、Bytes→BYTEA、Date→DATE、Time→TIME、
   Timestamp→TIMESTAMP、String/Json/其余→TEXT。
2. **字面量启发**（BATCH-111 保留）：对端是字符串字面量 → TEXT。
3. **INT8 缺省**：引擎主键恒 Int64，点查/范围主路径恰好正确。

**诚实边界**：只解析裸列名对端（限定名/表达式不查）；CTE/子查询产物表
不在 entity_graph，查不到时落到启发/缺省。

## 二、验证

| 测试 | 覆盖 | 结果 |
|---|---|---|
| `tokio_postgres_cleartext_query_and_prepared`（扩展） | `WHERE name = $1` 绑 `&"bob"` → 通过并取回 id=2（BATCH-111 缺省下被驱动拒） | 1/1 |
| 同文件 SCRAM 互操作 | 回归 | 1/1 |
| pgwire lib | `--features pg-wire --lib` | 102/102 |

## 三、登记说明

本批首提交（cd17b54bc）误用了 BATCH-112 编号——同事 plan66 S3
（BulkUpsert 矩阵，5f6ca59fd）已占用；be5645f92 全部改标 BATCH-113。
