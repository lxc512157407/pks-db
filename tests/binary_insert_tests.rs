use pks_db::PksResult;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::{BitcaskBackend, StorageBackend, pks_backend::CompactValue};

#[test]
fn test_binary_insert_single() -> PksResult<()> {
    let db = BitcaskBackend::open_memory()?;

    let entity = EntityDef {
        table_name: "test_table".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: true,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "value".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(&entity)?;

    let values = vec![
        CompactValue::I64(100),
        CompactValue::String("test_name".to_string()),
        CompactValue::F64(std::f64::consts::PI),
    ];

    db.insert_binary("test_table", 1, &values)?;

    let result = db.get("test_table", 1)?;
    assert!(result.is_some());

    let row = result.unwrap();
    assert_eq!(row.key, 1);

    Ok(())
}

#[test]
fn test_binary_insert_many() -> PksResult<()> {
    let db = BitcaskBackend::open_memory()?;

    let entity = EntityDef {
        table_name: "test_batch".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: true,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "count".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(&entity)?;

    let rows: Vec<(i64, &[CompactValue])> = vec![
        (1, &[CompactValue::I64(1), CompactValue::I64(10)]),
        (2, &[CompactValue::I64(2), CompactValue::I64(20)]),
        (3, &[CompactValue::I64(3), CompactValue::I64(30)]),
    ];

    db.insert_many_binary("test_batch", &rows)?;

    for i in 1..=3 {
        let result = db.get("test_batch", i)?;
        assert!(result.is_some());
    }

    Ok(())
}

#[test]
fn test_binary_insert_no_json_conversion() -> PksResult<()> {
    let db = BitcaskBackend::open_memory()?;

    let entity = EntityDef {
        table_name: "binary_only".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: true,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "flag".to_string(),
                field_type: FieldType::Bool,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(&entity)?;

    let values = vec![CompactValue::I64(42), CompactValue::Bool(true)];

    db.insert_binary("binary_only", 1, &values)?;

    let result = db.get("binary_only", 1)?;
    assert!(result.is_some());

    let row = result.unwrap();
    let row_values = row.values.as_ref();

    assert_eq!(row_values.len(), 2);
    match &row_values[1] {
        CompactValue::Bool(b) => assert!(*b),
        _ => panic!("Expected Bool value"),
    }

    Ok(())
}
