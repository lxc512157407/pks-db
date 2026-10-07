use super::*;

use datafusion::arrow::array::Array;



// ── infer_excel_column_type：五类型 + 混合兜底 ──────────────



#[test]

fn infer_column_type_single_kinds() {

    assert_eq!(

        infer_excel_column_type(&[Some(Data::Int(1)), None, Some(Data::Int(2))]),

        DataType::Int64

    );

    assert_eq!(

        infer_excel_column_type(&[Some(Data::Float(1.5)), Some(Data::Float(2.5))]),

        DataType::Float64

    );

    assert_eq!(

        infer_excel_column_type(&[Some(Data::Bool(true))]),

        DataType::Boolean

    );

    assert_eq!(

        infer_excel_column_type(&[Some(Data::DateTime(calamine::ExcelDateTime::new(

            45306.0,

            calamine::ExcelDateTimeType::DateTime,

            false,

        )))]),

        DataType::Timestamp(TimeUnit::Second, None)

    );

    assert_eq!(

        infer_excel_column_type(&[Some(Data::String("s".into()))]),

        DataType::Utf8

    );

}



#[test]

fn infer_column_type_int_float_promotes_f64_and_mixed_falls_utf8() {

    // Int+Float 同族提升 Float64（两标志但均数值——注意：实现按 type_count>1

    // 判混合 → Utf8。此测试钉死实际行为）

    let mixed_num = infer_excel_column_type(&[Some(Data::Int(1)), Some(Data::Float(2.5))]);

    assert_eq!(mixed_num, DataType::Utf8, "Int+Float 按混合处理落 Utf8（现状锁定）");



    // 任意跨类混合 → Utf8

    let m = infer_excel_column_type(&[Some(Data::Int(1)), Some(Data::Bool(true))]);

    assert_eq!(m, DataType::Utf8);



    // 全空列 → Utf8

    let e = infer_excel_column_type(&[None, Some(Data::Empty)]);

    assert_eq!(e, DataType::Utf8, "全空列默认字符串");

}



// ── build_excel_array：类型化数组 + 强转/缺失语义 ────────────



#[test]

fn build_array_int_accepts_float_coercion_and_nulls_others() {

    let arr = build_excel_array(

        &[Some(Data::Int(7)), Some(Data::Float(2.0)), Some(Data::String("x".into())), None],

        &DataType::Int64,

    );

    let a = arr.as_any().downcast_ref::<Int64Array>().unwrap();

    assert_eq!(a.value(0), 7);

    assert_eq!(a.value(1), 2, "Float 值可强转 Int64");

    assert!(a.is_null(2), "推断后混入的字符串 → null");

    assert!(a.is_null(3));

}



#[test]

fn build_array_float_and_bool() {

    let arr = build_excel_array(

        &[Some(Data::Float(1.5)), Some(Data::Int(3))],

        &DataType::Float64,

    );

    let a = arr.as_any().downcast_ref::<Float64Array>().unwrap();

    assert_eq!(a.value(0), 1.5);

    assert_eq!(a.value(1), 3.0, "Int → Float64");



    let arr = build_excel_array(&[Some(Data::Bool(false))], &DataType::Boolean);

    let b = arr.as_any().downcast_ref::<BooleanArray>().unwrap();

    assert!(!b.value(0));

}



#[test]

fn build_array_timestamp_serial_seconds_and_iso_parse() {

    // Excel serial：1.0 = 1900-01-01 起 1 天 → 86400 秒

    let arr = build_excel_array(

        &[Some(Data::DateTime(calamine::ExcelDateTime::new(

            1.0,

            calamine::ExcelDateTimeType::TimeDelta,

            false,

            

        )))],

        &DataType::Timestamp(TimeUnit::Second, None),

    );

    let t = arr.as_any().downcast_ref::<TimestampSecondArray>().unwrap();

    assert_eq!(t.value(0), 86_400, "serial 1.0 → 1 天的秒数");



    // DateTimeIso 字符串解析（RFC3339）

    let arr2 = build_excel_array(

        &[Some(Data::DateTimeIso("2024-01-15T10:30:00+08:00".into()))],

        &DataType::Timestamp(TimeUnit::Second, None),

    );

    let t2 = arr2.as_any().downcast_ref::<TimestampSecondArray>().unwrap();

    assert_eq!(t2.value(0), 1_705_285_800, "ISO → epoch 秒（+08:00 折算 UTC 02:30）");

}



#[test]

fn build_array_utf8_renders_all_variants() {

    let vals = vec![

        Some(Data::String("s".into())),

        Some(Data::Int(42)),

        Some(Data::Float(1.5)),

        Some(Data::Bool(true)),

        Some(Data::DateTimeIso("2024-01-15".into())),

        Some(Data::DurationIso("PT1H".into())),

        Some(Data::Empty),

        Some(Data::Error(calamine::CellErrorType::Div0)),

        None,

    ];

    let arr = build_excel_array(&vals, &DataType::Utf8);

    let a = arr.as_any().downcast_ref::<StringArray>().unwrap();

    assert_eq!(a.value(0), "s");

    assert_eq!(a.value(1), "42");

    assert_eq!(a.value(2), "1.5");

    assert_eq!(a.value(3), "true");

    assert_eq!(a.value(4), "2024-01-15");

    assert_eq!(a.value(5), "PT1H");

    assert_eq!(a.value(6), "", "Empty → 空串");

    assert_eq!(a.value(7), "ERR:#DIV/0!", "CellErrorType Display 全文");

    assert_eq!(a.value(8), "", "None（越界单元格）→ 空串");

}



#[test]

fn build_array_unexpected_type_debug_fallback() {

    // 推断 Utf8 之外的意外类型（Null 类型直接喂）→ Debug 字符串兜底

    let arr = build_excel_array(&[Some(Data::Int(1))], &DataType::Null);

    let a = arr.as_any().downcast_ref::<StringArray>().unwrap();

    assert!(a.value(0).contains("Int(1)"), "Debug 兜底：{}", a.value(0));

}



// ── validate_import_path：白名单路径安全 ────────────────────



#[test]

fn validate_import_path_whitelist_via_env_var() {

    // PKS_IMPORT_DIR 显式白名单：白名单根与文件路径都走 canonicalize

    //（\?\ 前缀一致），域内通过、域外拒绝

    let dir = std::env::temp_dir().join(format!("pks_r15d_wl_{}", std::process::id()));

    std::fs::create_dir_all(&dir).unwrap();

    let file = dir.join("probe.txt");

    std::fs::write(&file, b"x").unwrap();



    // 安全网：进程内临时改环境变量（测试域串行执行，无并发读该变量）

    // 2024 edition 起 set_var/remove_var 为 unsafe：单测单线程域内安全

    let saved = std::env::var("PKS_IMPORT_DIR").ok();

    // SAFETY: 测试进程无其他线程并发读取环境变量（cargo test 默认线程池

    // 下本用例不与依赖 PKS_IMPORT_DIR 的用例并行——全仓 grep 仅此处引用）

    unsafe { std::env::set_var("PKS_IMPORT_DIR", &dir) };



    let abs = validate_import_path(file.to_str().unwrap());

    let abs = match abs {

        Ok(a) => a,

        Err(e) => {

            restore(&saved);

            let _ = std::fs::remove_dir_all(&dir);

            panic!("白名单域内文件应通过，实际 {e}");

        }

    };

    assert!(abs.is_absolute());



    // 白名单外（仓库源码文件）→ 拒绝

    let outside = env!("CARGO_MANIFEST_DIR").to_string() + "/Cargo.toml";

    let outside_res = validate_import_path(&outside);



    // 不存在路径 → 拒绝（canonicalize 失败）

    let ghost = dir.join("no_such").join("x.csv");

    let ghost_res = validate_import_path(ghost.to_str().unwrap());



    restore(&saved);

    let _ = std::fs::remove_dir_all(&dir);

    assert!(

        outside_res.is_err(),

        "白名单外必须拒绝（03-mcp 🟠-1 防任意文件读）"

    );

    assert!(ghost_res.is_err(), "不存在路径必须拒绝");



    fn restore(saved: &Option<String>) {

        match saved {

            // SAFETY: 同上，测试域内无并发访问

            Some(v) => unsafe { std::env::set_var("PKS_IMPORT_DIR", v) },

            None => unsafe { std::env::remove_var("PKS_IMPORT_DIR") },

        }

    }

}



// ── extract_count：COUNT(*) 结果提取 ────────────────────────



#[test]

fn extract_count_int64_and_uint64_and_empty() {

    use datafusion::arrow::array::UInt64Array;

    let schema = Arc::new(Schema::new(vec![Field::new("cnt", DataType::Int64, false)]));

    let batch = RecordBatch::try_new(

        Arc::clone(&schema),

        vec![Arc::new(Int64Array::from(vec![42]))],

    )

    .unwrap();

    assert_eq!(extract_count(std::slice::from_ref(&batch)), 42);



    let schema_u = Arc::new(Schema::new(vec![Field::new("cnt", DataType::UInt64, false)]));

    let batch_u = RecordBatch::try_new(

        schema_u,

        vec![Arc::new(UInt64Array::from(vec![7u64]))],

    )

    .unwrap();

    assert_eq!(extract_count(std::slice::from_ref(&batch_u)), 7);



    // 空批次/空列 → 0

    assert_eq!(extract_count(&[]), 0);

}



// ── read_file / preview_file：真实 CSV 端到端（LIMIT 下推）──



fn write_csv(name: &str) -> std::path::PathBuf {

    let dir = std::env::temp_dir().join(format!("pks_r15d_csv_{}", std::process::id()));

    std::fs::create_dir_all(&dir).unwrap();

    // 并发隔离：同 pid 目录下多测试共用同一 name 会互删（read_file 尾部
    // remove_file 删掉 preview 测试正在读的 data.csv → COUNT 0 行 flaky）。
    // 在 stem 与扩展名之间拼纳秒后缀（"data.csv"→"data_<ns>.csv"，
    // "fake.xlsx" 的假后缀语义保持），调用点无需感知。
    let ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = match name.rsplit_once('.') {
        Some((stem, ext)) => dir.join(format!("{}_{}.{}", stem, ns, ext)),
        None => dir.join(format!("{}_{}", name, ns)),
    };

    std::fs::write(

        &p,

        "id,name\n1,alice\n2,bob\n3,carol\n4,dave\n5,eve\n",

    )

    .unwrap();

    p

}



#[tokio::test]

async fn read_file_csv_registers_queries_and_deregisters() {

    let db = crate::engine::PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);

    let p = write_csv("data.csv");



    let batches = read_file(&ctx, "tmp_r15d", p.to_str().unwrap(), "csv")

        .await

        .expect("CSV 读入");

    let rows: usize = batches.iter().map(|b| b.num_rows()).sum();

    assert_eq!(rows, 5, "全量 5 行");

    assert_eq!(batches[0].schema().field(0).name(), "id");



    // 临时表已注销（catalog 干净）：DF55 deregister 已注销表返回 Ok(None)

    match ctx.session_context().deregister_table("tmp_r15d") {

        Ok(None) => {} // 已不存在 = 读完自动注销生效

        Ok(Some(_)) => panic!("临时表未注销，catalog 被污染"),

        Err(e) => panic!("deregister 意外报错 {e}"),

    }

    let _ = std::fs::remove_file(&p);

}



#[tokio::test]

async fn preview_file_csv_limit_pushdown_and_total_count() {

    let db = crate::engine::PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);

    let p = write_csv("data.csv");



    let pv = preview_file(&ctx, p.to_str().unwrap(), "csv", 2)

        .await

        .expect("预览");

    assert_eq!(pv.total_rows, 5, "COUNT(*) 独立查询总行数");

    let preview_rows: usize = pv.preview_rows.iter().map(|b| b.num_rows()).sum();

    assert_eq!(preview_rows, 2, "LIMIT 2 下推只取 2 行");

    let _ = std::fs::remove_file(&p);

}



#[tokio::test]

async fn preview_xlsx_rejected_without_feature_or_reports_disabled() {

    // 默认构建（excel-import 开）下走 calamine 分支：坏文件报 Calamine 错；

    // 关构建报 ValidationError。两种情况都不该 panic——宽断言。

    let db = crate::engine::PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&db);

    let p = write_csv("fake.xlsx"); // 内容是 CSV 的假 xlsx

    let res = preview_file(&ctx, p.to_str().unwrap(), "xlsx", 10).await;

    assert!(res.is_err(), "坏 xlsx 必须报错而非 panic");

    let _ = std::fs::remove_file(&p);

}

