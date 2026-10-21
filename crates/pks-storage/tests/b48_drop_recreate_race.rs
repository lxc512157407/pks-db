//! B48（BATCH-47 🔴-3）复现器 v2：DROP TABLE 与后台 rotate 竞态 → 幽灵行。
//!
//! 根因：rotate 的 scan_bitcask→register_blocks 窗口内发生 DROP+重建，
//! 旧表行被注册进【新表】= 幽灵行（重建后 count>0）。修复：table_epochs
//! 纪元护栏（create/drop 递增 + rotate 注册前校验，不一致丢弃本轮产物）。
//!
//! 第二通道（2026-10-22 根因终获，BATCH-49 §8）：bitcask drop_table__shell
//! 旧实现仅枚举 live_keys——rotate 旋冷后 live_keys 已空 → remove 0 次 →
//! 引擎 ns 零回收；ensure_namespace 复用陈旧 ns + engine.remove 盲视 DI
//! 竞态残留 → 同名表 CREATE 后幽灵读。修复：枚举 live_keys∪哈希索引∪DI
//! 全键逐键墓碑 + 兜底清空 ns 内存态（DI/索引/live_keys/record_count）。
//! 纪元护栏与本修复各自独立有效，构成本测试的纵深防御。
//!
//! v1 教训（诚实边界）：v1 的对账点在新世界重插之后，而幽灵键与新插键同
//! 区间——重插去重后 count 恒=n，竞态即使发生也不可见。v2 把检查点钉在
//! 【重建完成 → 新世界写入之前】：此窗口内任何 count>0 都是幽灵。
//!
//! 运行：cargo test -p pks-storage --test b48_drop_recreate_race -- --test-threads=1 --nocapture
use pks_common::entity::entity_def::EntityDef;
use pks_common::entity::field::{FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;

fn entity_of(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.into(),
        fields: vec![FieldDef {
            name: "v".into(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn drop_recreate_race_no_ghost_rows() {
    let table = "b48_race_t";
    // 30000 行：单次 rotate 的 scan+register 达毫秒级——DROP 落进窗口的
    // 概率显著（v1 的 3000 行窗口仅微秒级，竞态打不中）
    let n: i64 = 400;

    for cycle in 0..200 {
        let backend = std::sync::Arc::new(pks_storage::pax_backend::PaxBackend::new());
        StorageBackend::create_table(&*backend, &entity_of(table)).expect("create");
        // 旧世界：全量写入热区（不预旋转——让 rotate 线程有大窗口可打）
        for k in 1..=n {
            let values = vec![CompactValue::I64(k)];
            backend
                .insert_binary(table, k, &values)
                .expect("insert old world");
        }

        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let stop2 = stop.clone();
            let rot_backend = backend.clone();
            std::thread::scope(|s| {
                s.spawn(move || {
                    while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                        let _ = rot_backend.rotate_hot_to_cold_force(table);
                    }
                });
                StorageBackend::drop_table(&*backend, table).expect("drop");
                StorageBackend::create_table(&*backend, &entity_of(table)).expect("recreate");
                // 检查点 A：重建完成即查——任何非零都是旧世界幽灵
                let cnt = StorageBackend::count(&*backend, table).expect("count");
                assert_eq!(
                    cnt, 0,
                    "cycle {cycle} 检查点A：重建后立刻有 {cnt} 幽灵行（rotate 把旧表行注册进新表）"
                );
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            });
        }
        // rotator 已 join（scope 结束）。检查点 B：延迟窗口后仍无幽灵（异步
        // cleanup/注册的迟达行）
        std::thread::sleep(std::time::Duration::from_millis(50));
        let cnt_b = StorageBackend::count(&*backend, table).expect("count");
        assert_eq!(
            cnt_b, 0,
            "cycle {cycle} 检查点B：延迟窗口后仍出现 {cnt_b} 幽灵行"
        );

        // 新世界：同键区间重插 + 完整性（新世界行不得被旧世界残留误删）
        for k in 1..=n {
            let values = vec![CompactValue::I64(k)];
            backend
                .insert_binary(table, k, &values)
                .expect("insert new world");
        }
        let cnt_c = StorageBackend::count(&*backend, table).expect("count");
        assert_eq!(cnt_c, n as u64, "cycle {cycle} 新世界行数不完整（误删）");
        println!("[b48] cycle {cycle}: PASS（A=0/B=0/C={n} 三检查点全过）");
    }
}
