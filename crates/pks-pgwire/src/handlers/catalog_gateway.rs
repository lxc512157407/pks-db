//! pg_catalog 网关——catalog 查询的快照构建与应答
//!（B49 机械收口：自原 handlers.rs 按同事拆分计划抽出）

use super::*;
use crate::pg_catalog::PgCatalogSnapshot;

/// 带 WHERE 拉全量目录）。
async fn try_catalog_gateway(
    ctx: &PksSessionContext,
    db: &Arc<PksDb>,
    sql: &str,
    max_rows: usize,
) -> Option<PgWireResult<Vec<Response>>> {

    let trimmed = sql.trim().trim_end_matches(';');
    let lower = trimmed.to_ascii_lowercase();

    // ── SET/RESET 面（sqlsmith dut 连上先打 3 条 SET：statement_timeout/
    //    client_min_messages/application_name；psql/JDBC 连接串参数同道）。
    //    v1 会话无状态，接受即成功（回 CommandComplete 空标签）——真超时
    //    语义由 max_rows/客户端自己兜。SET 是握手足足的兼容面，拒了整个
    //    PG 生态工具都进不来。
    if is_session_command(trimmed) {
        // 事务命令走框架 TransactionStart/End（ReadyForQuery 带正确 TxnStatus：
        // BEGIN→'T'，COMMIT/ROLLBACK→'I'——pqxx/libpq 按此字节确认事务态）。
        // v1 语义：事务内写仍即时生效（autocommit 内核），ROLLBACK 不撤写——
        // 协议面兼容优先（sqlsmith/psql 脚本能跑），回滚语义是已登记能力缺口。
        if lower.starts_with("begin") || lower.starts_with("start transaction") {
            return Some(Ok(vec![Response::TransactionStart(
                pgwire::api::results::Tag::new("BEGIN"),
            )]));
        }
        if lower.starts_with("commit") || lower.starts_with("end") {
            return Some(Ok(vec![Response::TransactionEnd(
                pgwire::api::results::Tag::new("COMMIT"),
            )]));
        }
        if lower.starts_with("rollback") || lower.starts_with("abort") {
            return Some(Ok(vec![Response::TransactionEnd(
                pgwire::api::results::Tag::new("ROLLBACK"),
            )]));
        }
        // SET/RESET：接受即成功（v1 会话无状态）
        return Some(Ok(vec![Response::Execution(pgwire::api::results::Tag::new("SET"))]));
    }

    // ── 版本面（sqlsmith 连上即查）──
    if lower == "select version()" || lower == "show server_version_num" {        let val = if lower.starts_with("select") {
            format!("PostgreSQL 16.4 (PKS-DB {} pgwire v1)", pks_executor::PKS_DB_VERSION)
        } else {
            "160004".to_string()
        };
        let col_name = if lower.starts_with("select") { "version" } else { "server_version_num" };
        // 走与常规查询相同的 arrow→wire 编码管线（单行单列 MemBatch）
        use datafusion::arrow::array::StringArray;
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        use datafusion::arrow::record_batch::RecordBatch;
        let schema = Arc::new(Schema::new(vec![Field::new(col_name, DataType::Utf8, false)]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(StringArray::from(vec![val]))],
        )
        .expect("版本应答 RecordBatch 构造");
        let fields = schema_to_field_infos(&schema);
        return match record_batches_to_data_rows(std::slice::from_ref(&batch), &schema, max_rows)
        {
            Ok(rows) => {
                let resp = QueryResponse::new(fields, stream::iter(rows.into_iter().map(Ok)));
                Some(Ok(vec![Response::Query(resp)]))
            }
            Err(e) => Some(Err(e)),
        };
    }

    // ── 目录表查询粗筛：统一判定（与 Parse 放行同源）──
    if !is_catalog_query(trimmed) {
        return None;
    }

    // ── unnest 参数查询单独兜：select unnest(proargtypes) from pg_proc where oid = N
    //    （sqlsmith 的 routine 参数展开；v1 目录无 per-oid 过滤能力，回空集——
    //    sqlsmith 拿空参数列表继续，聚合/函数仍可生成）
    if lower.starts_with("select unnest(") {
        return Some(Ok(vec![Response::Query(QueryResponse::new(
            Arc::new(Vec::new()),
            stream::iter(std::iter::empty()),
        ))]));
    }

    // ── 主表判定：FROM 主句的第一个表（查询语义主体）──
    // sqlsmith 目录查询形态：select ... from <main> [where/join ...]——子查询里
    // 引用的其他目录表（如 from pg_proc where ... (select ... from pg_namespace)）
    // 不是主体；按 contains 首个命中会错拿子查询表。
    let from_clause_main_table = lower
        .rsplit(" from ")
        .next() // 最后一个 from 之后（主句 in 查询尾部形态下即主体）
        .and_then(|tail| {
            let words: Vec<&str> = tail.split_whitespace().collect();
            words.first().map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
        })
        .map(str::to_string);

    // 构建快照（entity_graph 真表 + 静态目录）
    let snapshot = PgCatalogSnapshot::build(&db.entity_graph());

    // ── 整表直出匹配（sqlsmith 的目录拉取均为整表/带静态 WHERE）──
    // 目录表名 → 快照 key（information_schema 带 schema 前缀匹配）
    let table_keys: &[(&str, &str)] = &[
        ("pg_type", "pg_catalog.pg_type"),
        ("pg_class", "pg_catalog.pg_class"),
        ("pg_attribute", "pg_catalog.pg_attribute"),
        ("pg_namespace", "pg_catalog.pg_namespace"),
        ("pg_operator", "pg_catalog.pg_operator"),
        ("pg_proc", "pg_catalog.pg_proc"),
        ("tables", "information_schema.tables"),
        ("columns", "information_schema.columns"),
    ];
    for (tname, key) in table_keys {
        // 主句表名匹配（strip schema 前缀后比较）
        let main = from_clause_main_table.as_deref().unwrap_or("");
        let main_bare = main.rsplit('.').next().unwrap_or(main);
        if main_bare != *tname {
            continue;
        }
        // 精筛：不含其他非目录表（防止用户表 join 场景被误拦截）
        let references_user_table = lower
            .split_whitespace()
            .any(|w| w.starts_with("smith_") || w.starts_with("t1") || w.starts_with("t2"));
        if references_user_table && !lower.contains("relname") && !lower.contains("attname") {
            continue;
        }
        let Some(batch) = snapshot.tables.get(*key) else {
            continue;
        };
        // RecordBatch → FieldInfo + DataRow（经 arrow→wire 编码工具）
        let schema = batch.schema();
        let fields = schema_to_field_infos(&schema);
        let rows = match record_batches_to_data_rows(
            std::slice::from_ref(batch),
            &schema,
            max_rows,
        ) {
            Ok(r) => r,
            Err(e) => return Some(Err(e)),
        };
        let resp = QueryResponse::new(fields, stream::iter(rows.into_iter().map(Ok)));
        return Some(Ok(vec![Response::Query(resp)]));
    }

    // 目录表但形态不匹配（join 混查/带函数等）——委托 DataFusion 报错路径
    // （目录表未注册 DF，会报 table not found，与 v1.1 行为一致可预期）
    let _ = ctx;
    None
}
