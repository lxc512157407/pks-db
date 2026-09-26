use super::*;
use pks_common::entity::{FieldDef, FieldType};

fn fd(name: &str, ft: FieldType) -> FieldDef {
    FieldDef {
        name: name.into(),
        field_type: ft,
        ..Default::default()
    }
}

#[test]
fn field_type_mapping_full_table() {
    assert_eq!(field_type_to_arrow(&FieldType::I64), DataType::Int64);
    assert_eq!(field_type_to_arrow(&FieldType::F64), DataType::Float64);
    assert_eq!(field_type_to_arrow(&FieldType::String), DataType::Utf8);
    assert_eq!(field_type_to_arrow(&FieldType::Bool), DataType::Boolean);
    assert_eq!(field_type_to_arrow(&FieldType::Bytes), DataType::Binary);
    assert_eq!(field_type_to_arrow(&FieldType::Json), DataType::Utf8);
    assert_eq!(field_type_to_arrow(&FieldType::Date), DataType::Date32);
    assert_eq!(field_type_to_arrow(&FieldType::Serial), DataType::Int64);
    assert_eq!(
        field_type_to_arrow(&FieldType::Uuid),
        DataType::FixedSizeBinary(16)
    );
    assert_eq!(
        field_type_to_arrow(&FieldType::Decimal { precision: 38, scale: 10 }),
        DataType::Decimal128(38, 10)
    );
}

#[test]
fn hidden_field_excluded_from_schema() {
    let fields = vec![
        fd("id", FieldType::I64),
        FieldDef {
            name: "secret".into(),
            field_type: FieldType::String,
            hidden: true,
            ..Default::default()
        },
    ];
    let schema = fields_to_schema(&fields);
    assert_eq!(schema.fields().len(), 1, "hidden 排除");
    assert_eq!(schema.field(0).name(), "id");
}

#[test]
fn arrow_to_pks_inverse_basic() {
    // 基础类型往返：FieldType → Arrow → FieldType 等值
    for ft in [FieldType::I64, FieldType::F64, FieldType::String, FieldType::Bool] {
        let a = field_type_to_arrow(&ft);
        let back = arrow_to_pks(&a);
        assert!(
            matches!((&ft, &back), (FieldType::I64, FieldType::I64)
                | (FieldType::F64, FieldType::F64)
                | (FieldType::String, FieldType::String)
                | (FieldType::Bool, FieldType::Bool)),
            "{ft:?} → {a:?} → {back:?}"
        );
    }
}
