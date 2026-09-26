use super::*;



#[tokio::test]

async fn preview_csv_empty() {

    let db = crate::engine::PksDb::open_memory().expect("open_memory");

    let ctx = PksSessionContext::new(&db);

    let tmp = std::env::temp_dir().join("__pks_empty_test.csv");

    std::fs::write(&tmp, "").unwrap();



    let result = preview_file(&ctx, tmp.to_str().unwrap(), "csv", 10)

        .await

        .expect("preview empty csv");

    assert_eq!(result.total_rows, 0);

    assert!(result.preview_rows.is_empty());

}



#[test]

fn infer_excel_column_type_int() {

    let values = vec![Some(Data::Int(1)), Some(Data::Int(2)), Some(Data::Empty)];

    assert_eq!(infer_excel_column_type(&values), DataType::Int64);

}



#[test]

fn infer_excel_column_type_mixed() {

    let values = vec![

        Some(Data::Int(1)),

        Some(Data::Float(2.5)),

        Some(Data::Empty),

    ];

    assert_eq!(infer_excel_column_type(&values), DataType::Utf8);

}



#[test]

fn infer_excel_column_type_datetime() {

    use calamine::ExcelDateTimeType;

    let values = vec![

        Some(Data::DateTime(calamine::ExcelDateTime::new(

            44927.0,

            ExcelDateTimeType::DateTime,

            false,

        ))),

        Some(Data::Empty),

    ];

    assert_eq!(

        infer_excel_column_type(&values),

        DataType::Timestamp(TimeUnit::Second, None)

    );

}

