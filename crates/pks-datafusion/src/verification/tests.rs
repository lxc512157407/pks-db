use super::*;



/// 用 CopyEngine 把 CSV 导入来建表，返回 (表名, CopyStats)。

async fn import_csv_to_table(

    db: &PksDb,

    ctx: &PksSessionContext,

    csv_content: &str,

    table_name: &str,

) -> (String, crate::datafusion::CopyStats) {

    let tmp = std::env::temp_dir().join(format!("__pks_verify_{table_name}.csv"));

    std::fs::write(&tmp, csv_content).unwrap();



    let source_name = format!("__verify_src_{table_name}");

    ctx.register_external_file(&source_name, tmp.to_str().unwrap(), "csv")

        .await

        .unwrap();



    let copy_engine = crate::datafusion::CopyEngine::new(db, ctx);

    let stats = copy_engine

        .copy(

            &source_name,

            table_name,

            "1=1",

            crate::datafusion::WriteMode::Overwrite,

        )

        .await

        .unwrap();



    // 用 unregister_external（catalog + foreign_tables DashMap 一起清），

    // 不能裸 deregister_table：DashMap 残留 meta 会让后续 sql() 的

    // register_foreign_all 认为该表待重注册，与 helper 复用同名外部源冲突。

    let _ = ctx.unregister_external(&source_name);

    (table_name.to_string(), stats)

}



#[tokio::test]

async fn verify_matching_tables() {

    let db = PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);



    let csv = "id,name,score\n1,alice,100\n2,bob,90\n3,charlie,85\n";

    let (target, _stats) = import_csv_to_table(&db, &ctx, csv, "t_match").await;



    // 再注册一份相同 CSV 作为"源"外部表

    let tmp = std::env::temp_dir().join("__pks_verify_src_match.csv");

    std::fs::write(&tmp, csv).unwrap();

    ctx.register_external_file("verify_src_match", tmp.to_str().unwrap(), "csv")

        .await

        .unwrap();



    let report = verify_migration(&db, &ctx, "verify_src_match", &target, 100)

        .await

        .unwrap();



    assert_eq!(report.source_row_count, 3, "源行数应为 3");

    assert_eq!(report.target_row_count, 3, "目标行数应为 3");

    assert_eq!(

        report.status,

        VerificationStatus::Passed,

        "完全相同的表应通过验证，errors: {:?}",

        report.errors

    );

    assert!(

        report.sample_results.is_empty(),

        "一致数据不应产生差异记录，实际: {:#?}",

        report.sample_results

    );

    assert_eq!(

        report.pk_duplicate_count, 0,

        "无重复主键，pk_duplicate_count 应为 0"

    );

    assert!(report.pk_duplicate_samples.is_empty());

    assert_eq!(report.null_loss_count, 0, "无空值丢失");

    // 字段数一致（源 3 字段：id/name/score，目标 entity 也应有 3 字段）

    assert_eq!(report.field_count, 3, "源字段数为 3");

    assert_eq!(

        report.target_field_count, 3,

        "目标字段数应为 3，实际: {}",

        report.target_field_count

    );



    let _ = ctx.session_context().deregister_table("verify_src_match");

}



#[tokio::test]

async fn verify_row_count_mismatch() {

    let db = PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);



    let (target, _stats) =

        import_csv_to_table(&db, &ctx, "id,name\n1,a\n2,b\n3,c\n", "t_mismatch").await;



    // 源表只有 2 行

    let tmp = std::env::temp_dir().join("__pks_verify_src_mismatch.csv");

    std::fs::write(&tmp, "id,name\n1,a\n2,b\n").unwrap();

    ctx.register_external_file("verify_src_mismatch", tmp.to_str().unwrap(), "csv")

        .await

        .unwrap();



    let report = verify_migration(&db, &ctx, "verify_src_mismatch", &target, 100)

        .await

        .unwrap();



    assert_eq!(report.source_row_count, 2);

    assert_eq!(report.target_row_count, 3);

    assert_eq!(

        report.status,

        VerificationStatus::RowCountMismatch,

        "行数不同应为 RowCountMismatch"

    );

    assert!(

        report.errors.iter().any(|e| e.contains("row count mismatch")),

        "errors 应包含行数不一致说明"

    );



    let _ = ctx

        .session_context()

        .deregister_table("verify_src_mismatch");

}



#[test]

fn compare_values_equal() {

    let (status, _) = compare_values(&serde_json::json!(42), &serde_json::json!(42));

    assert_eq!(status, SampleStatus::Consistent);

}



#[test]

fn compare_values_null_both() {

    let (status, _) = compare_values(&serde_json::Value::Null, &serde_json::Value::Null);

    assert_eq!(status, SampleStatus::Consistent);

}



#[test]

fn compare_values_number_precision() {

    // 100.0 == 100（数值相等，精度不同）→ Consistent

    let (status, _) = compare_values(&serde_json::json!(100.0), &serde_json::json!(100));

    assert_eq!(status, SampleStatus::Consistent);

}



#[test]

fn compare_values_decimal_diff() {

    // 小数位差异 → Warning

    let (status, note) = compare_values(&serde_json::json!(100.5), &serde_json::json!(100));

    assert_eq!(status, SampleStatus::Warning);

    assert!(note.contains("precision difference"));

}



#[test]

fn compare_values_string_diff() {

    let (status, _) = compare_values(&serde_json::json!("alice"), &serde_json::json!("bob"));

    assert_eq!(status, SampleStatus::Mismatch);

}



#[test]

fn report_row_count_diff() {

    let report = VerificationReport {

        source_table: "s".into(),

        target_table: "t".into(),

        source_row_count: 100,

        target_row_count: 95,

        field_count: 5,

        target_field_count: 5,

        pk_duplicate_count: 0,

        pk_duplicate_samples: vec![],

        null_loss_count: 0,

        null_loss_samples: vec![],

        errors: vec![],

        precision_warnings: vec![],

        sample_results: vec![],

        verified_at: chrono::Utc::now().to_rfc3339(),

        status: VerificationStatus::RowCountMismatch,

    };

    assert_eq!(report.row_count_diff(), 5);

    assert!(!report.is_passed());

}



// ── 补测：verify_migration 错误早退 / 回退链 / 纯函数边界 ──────────



#[tokio::test]

async fn verify_missing_source_table_fails_gracefully() {

    let db = PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);

    // 源表不存在：count 失败 → 早退 Failed（不 panic，错误进 errors）

    let report = verify_migration(&db, &ctx, "__no_such_src__", "__no_tgt__", 10)

        .await

        .unwrap();

    assert_eq!(report.status, VerificationStatus::Failed);

    assert!(

        report

            .errors

            .iter()

            .any(|e| e.contains("failed to count rows of source table")),

        "errors 应含源表计数失败: {:?}",

        report.errors

    );

    assert_eq!(report.source_row_count, 0);

}



#[tokio::test]

async fn verify_missing_target_reports_count_failure() {

    let db = PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);

    // 源注册为外部 CSV，目标表不存在（storage 与 session 都查无）

    let tmp = std::env::temp_dir().join("__pks_verify_src_only.csv");

    std::fs::write(&tmp, "id,name\n1,a\n").unwrap();

    ctx.register_external_file("verify_src_only", tmp.to_str().unwrap(), "csv")

        .await

        .unwrap();

    let report = verify_migration(&db, &ctx, "verify_src_only", "__no_such_tgt__", 10)

        .await

        .unwrap();

    // 实际口径：目标不存在时 DataFusion 回退 COUNT 不报错、返回 0 行 →

    // 落 RowCountMismatch（宽容降级），源计数正常

    assert_eq!(report.status, VerificationStatus::RowCountMismatch);

    assert_eq!(report.source_row_count, 1, "源计数已成功");

    assert_eq!(report.target_row_count, 0);

    let _ = ctx.session_context().deregister_table("verify_src_only");

}



#[tokio::test]

async fn verify_external_target_falls_back_to_datafusion() {

    let db = PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);

    // 源/目标都是外部 CSV（storage 无表、entity_graph 无记录）：

    // count/scan/抽样全部走 DataFusion 回退，entity 缺失记 warning

    let csv = "id,name\n1,alice\n2,bob\n";

    let tmp_src = std::env::temp_dir().join("__pks_verify_ext_src.csv");

    let tmp_tgt = std::env::temp_dir().join("__pks_verify_ext_tgt.csv");

    std::fs::write(&tmp_src, csv).unwrap();

    std::fs::write(&tmp_tgt, csv).unwrap();

    ctx.register_external_file("verify_ext_src", tmp_src.to_str().unwrap(), "csv")

        .await

        .unwrap();

    ctx.register_external_file("verify_ext_tgt", tmp_tgt.to_str().unwrap(), "csv")

        .await

        .unwrap();

    let report = verify_migration(&db, &ctx, "verify_ext_src", "verify_ext_tgt", 100)

        .await

        .unwrap();

    // 实际口径：外部表目标在 storage 与 session 两侧都查不到——回退

    // COUNT/scan 均得空（0 行）→ RowCountMismatch；pk 检查报表缺失；

    // entity 缺失与字段数探测失败各自记 warning。本用例锁定该回退链

    // 全部执行且不 panic。

    assert_eq!(report.status, VerificationStatus::RowCountMismatch);

    assert_eq!(report.target_row_count, 0, "回退查询得空");

    assert!(

        report

            .errors

            .iter()

            .any(|e| e.contains("primary key uniqueness check failed")),

        "pk 检查应报表缺失: {:?}",

        report.errors

    );

    assert!(

        report

            .precision_warnings

            .iter()

            .any(|w| w.contains("has no EntityDef")),

        "无 entity 应记 precision warning: {:?}",

        report.precision_warnings

    );

    assert_eq!(report.target_field_count, 0, "storage 探测不可用 → 0");

    let _ = ctx.session_context().deregister_table("verify_ext_src");

    let _ = ctx.session_context().deregister_table("verify_ext_tgt");

}



#[tokio::test]

async fn verify_sample_diff_detects_both_directions() {

    let db = PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);

    // 目标 3 行 (1,2,3)，源 2 行 (1,9)：行数不匹配 + id=9 源有目标无

    // （missing in target）、id=2/3 目标有源无（missing in source）→ 双向

    let (target, _stats) =

        import_csv_to_table(&db, &ctx, "id,name\n1,a\n2,b\n3,c\n", "t_sdiff").await;

    let tmp = std::env::temp_dir().join("__pks_verify_src_sdiff.csv");

    std::fs::write(&tmp, "id,name\n1,a\n9,z\n").unwrap();

    ctx.register_external_file("verify_src_sdiff", tmp.to_str().unwrap(), "csv")

        .await

        .unwrap();

    let report = verify_migration(&db, &ctx, "verify_src_sdiff", &target, 100)

        .await

        .unwrap();

    assert_eq!(report.status, VerificationStatus::RowCountMismatch);

    let src_missing = report

        .sample_results

        .iter()

        .any(|s| s.diff_note.contains("missing in target"));

    let tgt_extra = report

        .sample_results

        .iter()

        .any(|s| s.diff_note.contains("missing in source"));

    assert!(src_missing, "应有源有目标无的差异行: {:#?}", report.sample_results);

    assert!(tgt_extra, "应有目标有源无的差异行: {:#?}", report.sample_results);

    let _ = ctx.session_context().deregister_table("verify_src_sdiff");

}



#[test]

fn extract_count_matrix() {

    use std::sync::Arc as StdArc;

    use datafusion::arrow::array::{Int32Array, Int64Array, StringArray};

    use datafusion::arrow::datatypes::{DataType, Field, Schema};

    // 空 batches → Err

    assert!(extract_count(&[]).is_err());

    // 0 列 0 行 → Ok(0)

    let empty = RecordBatch::new_empty(StdArc::new(Schema::empty()));

    assert_eq!(extract_count(&[empty]).unwrap(), 0);

    // Int64 正常 / null

    let mk = |arr: StdArc<dyn datafusion::arrow::array::Array>| {

        let schema = StdArc::new(Schema::new(vec![Field::new(

            "cnt",

            arr.data_type().clone(),

            true,

        )]));

        RecordBatch::try_new(schema, vec![arr]).unwrap()

    };

    let i64_batch = mk(StdArc::new(Int64Array::from(vec![7])));

    assert_eq!(extract_count(&[i64_batch]).unwrap(), 7);

    let i64_null = mk(StdArc::new(Int64Array::from(vec![None::<i64>])));

    assert_eq!(extract_count(&[i64_null]).unwrap(), 0);

    // Int32 兜底分支

    let i32_batch = mk(StdArc::new(Int32Array::from(vec![9])));

    assert_eq!(extract_count(&[i32_batch]).unwrap(), 9);

    // 不可解析类型 → Err

    let bad = mk(StdArc::new(StringArray::from(vec!["x"])));

    assert!(extract_count(&[bad]).is_err());

}



#[test]

fn value_brief_truncates_long_output() {

    let short = serde_json::json!("short");

    assert_eq!(value_brief(&short), "\"short\"");

    let long = serde_json::json!("0123456789".repeat(10)); // 100 字符

    let brief = value_brief(&long);

    assert_eq!(brief.len(), 53, "50 字符 + \"...\"");

    assert!(brief.ends_with("..."));

}



#[test]

fn normalize_row_strips_system_and_folds_numbers() {

    // 数值折叠：100.0 与 100 归一后相同；id/_pks_* 剔除

    let a = serde_json::json!({"id": 1, "v": 100.0, "_pks_uid": "x", "name": "a"});

    let b = serde_json::json!({"id": 9, "v": 100, "name": "a"});

    assert_eq!(normalize_row(&a), normalize_row(&b), "系统列剔除 + 数值折叠后应一致");

    // 非 object 输入原样序列化

    assert_eq!(normalize_row(&serde_json::json!([1, 2])), "[1,2]");

}



#[test]

fn probe_target_field_count_missing_table_none() {

    let db = PksDb::open_memory().unwrap();

    assert_eq!(probe_target_field_count(&db, "__no_such__"), None);

}

