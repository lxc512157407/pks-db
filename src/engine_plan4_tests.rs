// =====================================================================
// Plan 4 S4.27: 多实例隔离测试
// =====================================================================
// 被 `text_indexes()`（fulltext feature 门控，pks-executor state.rs）跟随：
// fulltext 关闭时本文件不存在，符合按需打包语义。
#![cfg(feature = "fulltext")]

/// 核心隔离测试：实例 A 写入的存储数据，实例 B 查不到
///
/// 注：通过 executor 层直接操作 storage，绕过全局 entity 注册表。
#[test]
fn plan4_two_instances_are_isolated() {
    use crate::executor::DsqpExecutor;
    use std::sync::Arc;

    let storage_a: Arc<dyn crate::storage::StorageBackend> =
        Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());
    let storage_b: Arc<dyn crate::storage::StorageBackend> =
        Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());
    let exec_a = DsqpExecutor::new(storage_a);
    let exec_b = DsqpExecutor::new(storage_b);

    {
        let mut indexes = exec_a.text_indexes().write().unwrap();
        let idx = indexes.entry("iso_text".into()).or_default();
        idx.insert_doc(1, "hello world");
    }

    {
        let indexes_b = exec_b.text_indexes().read().unwrap();
        assert!(
            !indexes_b.contains_key("iso_text"),
            "实例 B 不应有实例 A 的文本索引"
        );
    }

    {
        let indexes_a = exec_a.text_indexes().read().unwrap();
        assert!(
            indexes_a.contains_key("iso_text"),
            "实例 A 应有自己的文本索引"
        );
    }
}

/// 向量索引隔离：实例 A 建立的向量索引，实例 B 搜索不到。
#[test]
fn plan4_vector_index_isolation() {
    use crate::executor::DsqpExecutor;
    use std::sync::Arc;

    let storage_a: Arc<dyn crate::storage::StorageBackend> =
        Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());
    let exec_a = DsqpExecutor::new(Arc::clone(&storage_a));
    let storage_b: Arc<dyn crate::storage::StorageBackend> =
        Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());
    let exec_b = DsqpExecutor::new(Arc::clone(&storage_b));

    {
        let mut stores = exec_a.vector_stores().write().unwrap();
        use crate::storage::vector::VectorStore;
        use parking_lot::Mutex;
        use std::sync::Arc as Arc2;
        let store = Arc2::new(Mutex::new(VectorStore::new_featured(4)));
        store.lock().insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
        stores.insert("iso_vec".into(), store);
    }

    {
        let stores_b = exec_b.vector_stores().read().unwrap();
        assert!(
            !stores_b.contains_key("iso_vec"),
            "实例 B 不应有实例 A 的向量索引"
        );
    }

    {
        let stores_a = exec_a.vector_stores().read().unwrap();
        assert!(
            stores_a.contains_key("iso_vec"),
            "实例 A 应有自己的向量索引"
        );
    }
}

/// PksDb Insert + VectorSearch 端到端验证，防止隔离改造破坏向量路径。
#[test]
fn plan4_debug_vector_insert_search() {
    use crate::auth::principal_context::scope_with_auth_sync;
    use crate::auth::Principal;

    let db = super::PksDb::open_memory().expect("创建失败");
    db.create_table(crate::entity::EntityDef {
        table_name: "vec_debug".into(),
        ..Default::default()
    })
    .expect("建表失败");

    // 🔴-18.99/S23.1 fail-closed：匿名 Insert 一律 PermissionDenied，
    // 以 super_admin 身份执行（kg_ops_boundary_tests.rs 同款先例）。
    let admin_scope = |req: &crate::protocol::DsqpRequest| {
        scope_with_auth_sync(Some(Principal::super_admin("plan4-test")), None, || {
            db.execute(req)
        })
    };

    let insert_req = crate::protocol::DsqpRequest {
        operation: crate::protocol::DsqpOperation::Insert,
        table: "vec_debug".into(),
        data: serde_json::json!({"key": "v1", "$vector": [1.0, 0.0, 0.0, 0.0]}),
        ..Default::default()
    };
    let resp = admin_scope(&insert_req).expect("插入失败");
    assert!(resp.error.is_none(), "插入错误: {:?}", resp.error);

    let stores = db.executor.vector_stores().read().unwrap();
    let keys: Vec<_> = stores.keys().collect();
    assert!(
        stores.contains_key("vec_debug"),
        "vector_stores 应包含 'vec_debug' 键, 实际键: {:?}, store_count: {}",
        keys,
        stores.len()
    );

    let search_req = crate::protocol::DsqpRequest {
        operation: crate::protocol::DsqpOperation::VectorSearch,
        table: "vec_debug".into(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(10),
        ..Default::default()
    };
    let search_resp = admin_scope(&search_req).expect("搜索失败");
    assert!(
        search_resp.total.unwrap_or(0) > 0,
        "搜索应返回结果, total={:?}, error={:?}",
        search_resp.total,
        search_resp.error
    );
}

/// 并发安全：8 线程并行各自持有独立 executor，不 data race。
#[test]
fn plan4_concurrent_instances_no_data_race() {
    use crate::executor::DsqpExecutor;
    use std::sync::Arc;

    let num_threads = 8;
    let mut handles = Vec::with_capacity(num_threads);

    for tid in 0..num_threads {
        let handle = std::thread::spawn(move || {
            let storage: Arc<dyn crate::storage::StorageBackend> =
                Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());
            let exec = DsqpExecutor::new(storage);
            let key = format!("ct{}", tid);

            {
                let mut stores = exec.vector_stores().write().unwrap();
                use crate::storage::vector::VectorStore;
                use parking_lot::Mutex;
                use std::sync::Arc as Arc2;
                let store = Arc2::new(Mutex::new(VectorStore::new_featured(2)));
                store.lock().insert(tid as u64, vec![tid as f32, 0.0], None);
                stores.insert(key.clone(), store);
            }

            let stores = exec.vector_stores().read().unwrap();
            assert!(stores.contains_key(&key), "线程 {} 应有自己的索引", tid);
        });
        handles.push(handle);
    }

    for h in handles {
        h.join().expect("线程不应 panic");
    }
}
