//! Plan 4 S4.27锛氬瀹炰緥闅旂娴嬭瘯锛坙ib 鍐呯疆锛?//!
//! 楠岃瘉 DsqpExecutor 瀹炰緥鍖栧悗锛屼袱涓嫭绔嬪疄渚嬬殑鐘舵€佸畬鍏ㄩ殧绂伙細
//! 1. 鏁版嵁闅旂锛氬疄渚?A 鍐欏叆鐨勬暟鎹紝瀹炰緥 B 鏌ヤ笉鍒?//! 2. 鍚戦噺绱㈠紩闅旂
//! 3. 瀛︿範鐘舵€侀殧绂伙細TransQL 寮曟搸鐨?RL 鍙嶉涓嶄覆瀹炰緥
//! 4. 骞跺彂瀹夊叏锛氬绾跨▼骞惰涓?data race

use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::PksDb;
use serde_json::json;
use std::thread;

/// 鏍稿績闅旂娴嬭瘯锛氬疄渚?A 鍐欏叆锛屽疄渚?B 鏌ヤ笉鍒?#[test]
fn two_instances_are_isolated() {
    let db_a = PksDb::open_memory().expect("瀹炰緥 A 鍒涘缓澶辫触");
    let db_b = PksDb::open_memory().expect("瀹炰緥 B 鍒涘缓澶辫触");

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test_table".into(),
        data: json!({"key": "a_data", "value": "hello"}),
        ..Default::default()
    };
    let resp_a = db_a.execute(&insert_req).expect("瀹炰緥 A 鎻掑叆搴旀垚鍔?);
    assert!(resp_a.error.is_none(), "瀹炰緥 A 鎻掑叆涓嶅簲鏈夐敊璇?);

    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        ..Default::default()
    };
    let resp_b = db_b.execute(&select_req).expect("瀹炰緥 B 鏌ヨ搴旀垚鍔?);
    assert_eq!(resp_b.total.unwrap_or(1), 0, "瀹炰緥 B 搴旀煡涓嶅埌瀹炰緥 A 鐨勬暟鎹?);

    let resp_a2 = db_a.execute(&select_req).expect("瀹炰緥 A 鏌ヨ搴旀垚鍔?);
    assert!(resp_a2.total.unwrap_or(0) > 0, "瀹炰緥 A 搴旇兘鏌ュ埌鑷繁鐨勬暟鎹?);
}

/// 鍚戦噺绱㈠紩闅旂锛氬疄渚?A 寤虹珛鐨勫悜閲忕储寮曪紝瀹炰緥 B 鎼滅储涓嶅埌
#[test]
fn vector_index_isolation() {
    let db_a = PksDb::open_memory().expect("瀹炰緥 A 鍒涘缓澶辫触");
    let db_b = PksDb::open_memory().expect("瀹炰緥 B 鍒涘缓澶辫触");

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "vectors".into(),
        data: json!({"key": "vec1", "$vector": [1.0, 0.0, 0.0, 0.0]}),
        ..Default::default()
    };
    db_a.execute(&insert_req).expect("鎻掑叆搴旀垚鍔?);

    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "vectors".into(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(10),
        ..Default::default()
    };
    let resp_b = db_b.execute(&search_req).expect("瀹炰緥 B 鎼滅储搴旀垚鍔?);
    assert_eq!(resp_b.total.unwrap_or(1), 0, "瀹炰緥 B 涓嶅簲鎼滃埌瀹炰緥 A 鐨勫悜閲?);

    let resp_a = db_a.execute(&search_req).expect("瀹炰緥 A 鎼滅储搴旀垚鍔?);
    assert!(resp_a.total.unwrap_or(0) > 0, "瀹炰緥 A 搴旀悳鍒拌嚜宸辩殑鍚戦噺");
}

/// 瀛︿範鐘舵€侀殧绂伙細TransQL 寮曟搸鐨?RL 鍙嶉涓嶄覆瀹炰緥
#[test]
fn learning_state_does_not_leak_between_instances() {
    let db_a = PksDb::open_memory().expect("瀹炰緥 A 鍒涘缓澶辫触");
    let db_b = PksDb::open_memory().expect("瀹炰緥 B 鍒涘缓澶辫触");

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "learn".into(),
        data: json!({"key": "l1", "$vector": [0.5, 0.5, 0.0, 0.0]}),
        ..Default::default()
    };
    db_a.execute(&insert_req).expect("鎻掑叆搴旀垚鍔?);

    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "learn".into(),
        vector: Some(vec![0.5, 0.5, 0.0, 0.0]),
        top_k: Some(5),
        ..Default::default()
    };

    // 瀹炰緥 A 璺戝娆℃悳绱㈢疮绉?RL 鍙嶉
    for _ in 0..5 {
        let _ = db_a.execute(&search_req);
    }

    // 瀹炰緥 B 鎼滅储锛堝涔犵姸鎬佸簲涓哄垵濮嬪€硷紝涓嶅彈 A 褰卞搷锛?    let resp_b = db_b.execute(&search_req).expect("瀹炰緥 B 鎼滅储搴旀垚鍔?);
    assert_eq!(
        resp_b.total.unwrap_or(1),
        0,
        "瀹炰緥 B 鐨勫涔犵姸鎬佸拰绱㈠紩涓嶅簲鍙楀疄渚?A 褰卞搷"
    );
}

/// 骞跺彂瀹夊叏锛? 绾跨▼骞惰鍚勮嚜鎸佹湁鐙珛瀹炰緥锛屼笉 data race
#[test]
fn concurrent_instances_no_data_race() {
    let num_threads = 8;
    let mut handles = Vec::with_capacity(num_threads);

    for thread_id in 0..num_threads {
        let handle = thread::spawn(move || {
            let db = PksDb::open_memory().expect("鍒涘缓瀹炰緥澶辫触");

            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: format!("t{}", thread_id),
                data: json!({"key": format!("k{}", thread_id), "val": thread_id}),
                ..Default::default()
            };
            db.execute(&insert_req).expect("鎻掑叆搴旀垚鍔?);

            let select_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: format!("t{}", thread_id),
                ..Default::default()
            };
            let resp = db.execute(&select_req).expect("鏌ヨ搴旀垚鍔?);
            assert_eq!(resp.total.unwrap_or(0), 1, "绾跨▼搴旀煡鍒拌嚜宸辩殑鏁版嵁");
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().expect("绾跨▼涓嶅簲 panic");
    }
}