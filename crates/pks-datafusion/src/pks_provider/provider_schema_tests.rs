use super::*;
use datafusion::arrow::datatypes::DataType;
use pks_storage::pax_backend::PaxBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;

fn setup() -> PksTableProvider {
    let storage = std::sync::Arc::new(PaxBackend::new());
    let entity = Arc::new(EntityDef {
        table_name: "p1".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "secret".into(), field_type: FieldType::String, hidden: true, ..Default::default() },
            FieldDef { name: "_pks_uid".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::F64, ..Default::default() },
        ],
        ..Default::default()
    });
    storage.create_table(&entity).unwrap();
    PksTableProvider::new(storage, "p1", entity)
}

#[test]
fn hidden_and_uid_excluded_from_schema() {
    let p = setup();
    let schema = p.schema();
    let names: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    assert_eq!(names, vec!["id", "v"], "hidden 与 _pks_uid 均不可见");
}

#[test]
fn schema_type_mapping() {
    let p = setup();
    let schema = p.schema();
    assert_eq!(schema.field_with_name("id").unwrap().data_type(), &DataType::Int64);
    assert_eq!(schema.field_with_name("v").unwrap().data_type(), &DataType::Float64);
}

#[test]
fn debug_shape_mentions_table() {
    let p = setup();
    let d = format!("{p:?}");
    assert!(d.contains("p1"), "{d}");
}
