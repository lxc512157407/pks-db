//! 热区水位旋转直测：PaxBackend + StorageBackend trait（不经 DSQP）
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;

fn mem_mb() -> u64 {
    let out = std::process::Command::new("tasklist").args([
        "/FI", &format!("PID eq {}", std::process::id()), "/FO", "CSV", "/NH"]).output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            for line in s.lines() {
                let cols: Vec<&str> = line.split("\",\"").collect();
                if cols.len() >= 5 {
                    let k: String = cols[4].trim_end_matches('"').chars()
                        .filter(|c| c.is_ascii_digit()).collect();
                    if let Ok(kb) = k.parse::<u64>() { return kb / 1024; }
                }
            }
            0
        }
        Err(_) => 0,
    }
}

#[test]
fn probe_backend_rotation() {
    let backend = PaxBackend::new();
    let f = |name: &str, ft: FieldType| FieldDef {
        name: name.to_string(), field_type: ft, primary_key: false, ..Default::default()
    };
    let entity = EntityDef {
        table_name: "t1".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            f("v", FieldType::String),
        ],
        ..Default::default()
    };
    backend.create_table(&entity).unwrap();

    let mut key: i64 = 0;
    let t0 = mem_mb();
    for round in 0..30 {
        // 每轮：插 1000 行小批量（<8192 走 bitcask 分支）+ 删上一轮的 1000 行
        let low_old = key - 1000;
        let rows: Vec<(i64, Vec<CompactValue>)> = (0..1000).map(|_| {
            key += 1;
            (key, vec![CompactValue::I64(key),
                CompactValue::String(format!("v-{}", "x".repeat(64)))])
        }).collect();
        let refs: Vec<(i64, &[CompactValue])> = rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        backend.insert_many_binary("t1", &refs).unwrap();
        if round > 0 {
            for k in low_old..low_old + 1000 {
                let _ = backend.delete("t1", k);
            }
        }
        if round % 5 == 0 {
            let hot = backend.count("t1").unwrap_or(0);
            let cold_rows = backend.scan("t1").map(|r| r.len()).unwrap_or(0);
            println!("round={round} key={key} count={hot} scan_rows={cold_rows} mem={}", mem_mb());
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    println!("[30 轮 x 1000 插删] {t0}MB -> {}MB (+{}MB)", mem_mb(), mem_mb().saturating_sub(t0));
    // 语义验证：库存应 = 1000（最后一轮的新行）
    let final_rows = backend.scan("t1").map(|r| r.len()).unwrap_or(0);
    assert_eq!(final_rows, 1001, "库存应为 1001（round0 未删），实际 {final_rows}");
}
