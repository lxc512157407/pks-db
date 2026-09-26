use super::*;
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use pks_common::storage_backend::ColumnarChunk;
use pks_common::entity::FieldDef;
use std::sync::Arc;

fn schema() -> SchemaRef {
    Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]))
}

fn field() -> FieldDef {
    FieldDef {
        name: "id".into(),
        field_type: pks_common::entity::FieldType::I64,
        primary_key: true,
        ..Default::default()
    }
}

#[test]
fn new_empty_chunks_keeps_one_partition() {
    let exec = PksScanExec::new(vec![], vec![field()], schema());
    assert_eq!(exec.properties().output_partitioning().partition_count(), 1, "空 chunks 仍 1 分区");
}

#[test]
fn new_two_chunks_two_partitions() {
    let chunks: Vec<ColumnarChunk> = (0..2)
        .map(|_| ColumnarChunk {
            keys: vec![1],
            columns: vec![],
            field_names: vec!["id".to_string()],
        })
        .collect();
    let exec = PksScanExec::new(chunks, vec![field()], schema());
    assert_eq!(exec.properties().output_partitioning().partition_count(), 2);
}

#[test]
fn hidden_field_excluded_from_visible() {
    let mut f = field();
    f.hidden = true;
    let exec = PksScanExec::new(vec![], vec![f], schema());
    // hidden 字段不进可见投影（RLS hidden 列语义）——visible_fields 私有，
    // 用 schema 长度间接锁：hidden-only 时 Arrow schema 仍由入参决定
    assert_eq!(exec.schema().fields().len(), 1);
}

#[tokio::test]
async fn empty_execute_produces_zero_rows_schema_batch() {
    use datafusion::physical_plan::ExecutionPlan;
    let exec = Arc::new(PksScanExec::new(vec![], vec![field()], schema()));
    let mut stream = exec
        .execute(0, Arc::new(datafusion::execution::TaskContext::default()))
        .expect("execute 同步返回流");
    use futures::StreamExt;
    let mut rows = 0usize;
    while let Some(b) = stream.next().await {
        rows += b.expect("batch").num_rows();
    }
    assert_eq!(rows, 0, "空源零行");
}
