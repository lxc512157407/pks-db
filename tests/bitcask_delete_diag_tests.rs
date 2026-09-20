use pks_db::storage::bitcask::format;
use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;

#[test]
fn bitcask_direct_delete_then_reopen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("bitcask_direct.pksdb");
    let db = pks_db::PksDb::open_path(&path).expect("open failed");
    db.create_table(pks_db::entity::EntityDef {
        table_name: "kv".into(),
        cluster_by: None,
        fields: vec![
            pks_db::entity::FieldDef {
                name: "id".into(),
                field_type: pks_db::entity::FieldType::I64,
                nullable: false,
                ..Default::default()
            },
            pks_db::entity::FieldDef {
                name: "val".into(),
                field_type: pks_db::entity::FieldType::I64,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("create_table failed");

    db.storage_handle()
        .insert(
            "kv",
            2,
            HashMap::from([("val".into(), serde_json::json!(20))]),
        )
        .expect("insert failed");
    let before = db.storage_handle().get("kv", 2).expect("get before delete");
    println!(
        "before delete: {:?}",
        before.as_ref().map(|r| r.values.get(1))
    );
    db.storage_handle().delete("kv", 2).expect("delete failed");

    let after = db.storage_handle().get("kv", 2).expect("get after delete");
    println!(
        "after delete (before flush): {:?}",
        after.as_ref().map(|r| r.values.get(1))
    );

    db.flush().expect("flush failed");
    drop(db);

    // inspect journal
    let journal_path = path.join("pks.data");
    if journal_path.exists() {
        let file = File::open(&journal_path).unwrap();
        let mut reader = BufReader::new(file);
        let mut offset = 0u64;
        let mut count = 0;
        loop {
            match format::read_frame(&mut reader, &mut offset) {
                Ok(Some((payload, payload_offset))) => {
                    if let Ok(record) = format::decode_record(&payload) {
                        println!("journal offset={} record={:?}", payload_offset, record);
                    }
                    count += 1;
                }
                Ok(None) => break,
                Err(e) => {
                    println!("journal error at offset {}: {:?}", offset, e);
                    break;
                }
            }
        }
        println!("total journal records: {}", count);
    }

    let db2 = pks_db::PksDb::open_path(&path).expect("reopen failed");
    let after_reopen = db2.storage_handle().get("kv", 2).expect("get after reopen");
    println!(
        "after reopen: {:?}",
        after_reopen.as_ref().map(|r| r.values.get(1))
    );
    assert!(
        after_reopen.is_none(),
        "key=2 should be deleted after reopen"
    );
}
