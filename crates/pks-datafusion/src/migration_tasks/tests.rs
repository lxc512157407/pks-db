use super::*;



#[test]

fn task_status_transitions() {

    assert!(!TaskStatus::Pending.is_terminal());

    assert!(!TaskStatus::Running.is_terminal());

    assert!(!TaskStatus::Paused.is_terminal());

    assert!(TaskStatus::Completed.is_terminal());

    assert!(TaskStatus::Failed.is_terminal());

    assert!(TaskStatus::Cancelled.is_terminal());

}



#[test]

fn task_status_roundtrip() {

    for s in [

        TaskStatus::Pending,

        TaskStatus::Running,

        TaskStatus::Paused,

        TaskStatus::Completed,

        TaskStatus::Failed,

        TaskStatus::Cancelled,

    ] {

        assert_eq!(TaskStatus::from_str(s.as_str()), s);

    }

}



#[test]

fn create_and_get_task() {

    let db = PksDb::open_memory().expect("open_memory");

    let task = MigrationTask {

        task_id: generate_task_id(),

        name: "test task".into(),

        source: "csv_orders".into(),

        target: "orders".into(),

        write_mode: "append".into(),

        condition: "1=1".into(),

        status: TaskStatus::Pending,

        rows_processed: 0,

        total_rows: 1000,

        rows_skipped: 0,

        last_offset: 0,

        batch_size: 500,

        parallelism: 4,

        buffer_mb: 64,

        memory_limit_mb: 1024,

        index_strategy: "realtime".into(),

        enable_compression: true,

        enable_vectorized_write: true,

        enable_encryption: false,

        enable_checksum: false,

        field_mappings: Vec::new(),

        created_at: chrono::Utc::now().to_rfc3339(),

        started_at: None,

        completed_at: None,

        error_message: None,

    };

    let tid = task.task_id.clone();

    create_task(&db, &task).unwrap();

    let loaded = get_task(&db, &tid).unwrap().unwrap();

    assert_eq!(loaded.name, "test task");

    assert_eq!(loaded.status, TaskStatus::Pending);

    assert_eq!(loaded.total_rows, 1000);

}



#[test]

fn update_status_running_to_completed() {

    let db = PksDb::open_memory().expect("open_memory");

    let task = MigrationTask {

        task_id: generate_task_id(),

        name: "t".into(),

        source: "s".into(),

        target: "t".into(),

        write_mode: "append".into(),

        condition: "1=1".into(),

        status: TaskStatus::Pending,

        rows_processed: 0,

        total_rows: 0,

        rows_skipped: 0,

        last_offset: 0,

        batch_size: 1000,

        parallelism: 4,

        buffer_mb: 64,

        memory_limit_mb: 1024,

        index_strategy: "realtime".into(),

        enable_compression: true,

        enable_vectorized_write: true,

        enable_encryption: false,

        enable_checksum: false,

        field_mappings: Vec::new(),

        created_at: chrono::Utc::now().to_rfc3339(),

        started_at: None,

        completed_at: None,

        error_message: None,

    };

    let tid = task.task_id.clone();

    create_task(&db, &task).unwrap();



    // Pending → Running → Completed

    update_task_status(&db, &tid, TaskStatus::Running).unwrap();

    assert_eq!(

        get_task(&db, &tid).unwrap().unwrap().status,

        TaskStatus::Running

    );



    update_task_status(&db, &tid, TaskStatus::Completed).unwrap();

    let final_task = get_task(&db, &tid).unwrap().unwrap();

    assert_eq!(final_task.status, TaskStatus::Completed);

    assert!(final_task.completed_at.is_some());



    // 终态不可变更

    assert!(update_task_status(&db, &tid, TaskStatus::Running).is_err());

}



#[test]

fn update_progress_and_fail() {

    let db = PksDb::open_memory().expect("open_memory");

    let task = MigrationTask {

        task_id: generate_task_id(),

        name: "t".into(),

        source: "s".into(),

        target: "t".into(),

        write_mode: "append".into(),

        condition: "1=1".into(),

        status: TaskStatus::Running,

        rows_processed: 0,

        total_rows: 100,

        rows_skipped: 0,

        last_offset: 0,

        batch_size: 10,

        parallelism: 4,

        buffer_mb: 64,

        memory_limit_mb: 1024,

        index_strategy: "realtime".into(),

        enable_compression: true,

        enable_vectorized_write: true,

        enable_encryption: false,

        enable_checksum: false,

        field_mappings: Vec::new(),

        created_at: chrono::Utc::now().to_rfc3339(),

        started_at: Some(chrono::Utc::now().to_rfc3339()),

        completed_at: None,

        error_message: None,

    };

    let tid = task.task_id.clone();

    create_task(&db, &task).unwrap();



    update_task_progress(&db, &tid, 50, 2, 500).unwrap();

    let t = get_task(&db, &tid).unwrap().unwrap();

    assert_eq!(t.rows_processed, 50);

    assert_eq!(t.rows_skipped, 2);

    assert_eq!(t.last_offset, 500);



    fail_task(&db, &tid, "连接超时").unwrap();

    let t = get_task(&db, &tid).unwrap().unwrap();

    assert_eq!(t.status, TaskStatus::Failed);

    assert_eq!(t.error_message, Some("连接超时".into()));

}



#[test]

fn list_and_delete_task() {

    let db = PksDb::open_memory().expect("open_memory");

    for i in 0..3 {

        let task = MigrationTask {

            task_id: format!("task_list_{i}"),

            name: format!("task {i}"),

            source: "s".into(),

            target: "t".into(),

            write_mode: "append".into(),

            condition: "1=1".into(),

            status: if i == 0 {

                TaskStatus::Completed

            } else {

                TaskStatus::Pending

            },

            rows_processed: 0,

            total_rows: 0,

            rows_skipped: 0,

            last_offset: 0,

            batch_size: 1000,

            parallelism: 4,

            buffer_mb: 64,

            memory_limit_mb: 1024,

            index_strategy: "realtime".into(),

            enable_compression: true,

            enable_vectorized_write: true,

            enable_encryption: false,

            enable_checksum: false,

            field_mappings: Vec::new(),

            created_at: chrono::Utc::now().to_rfc3339(),

            started_at: None,

            completed_at: None,

            error_message: None,

        };

        create_task(&db, &task).unwrap();

    }



    let list = list_tasks(&db).unwrap();

    assert_eq!(list.len(), 3);



    // 非终态不可删除

    assert!(delete_task(&db, "task_list_1").is_err());

    // 终态可删除

    assert!(delete_task(&db, "task_list_0").unwrap());

    assert_eq!(list_tasks(&db).unwrap().len(), 2);

}



/// A3 回归：进程重启后残留的 Running 孤儿任务必须被回收为 Paused，

/// 否则前端永远卡在"运行中"僵尸态。

#[test]

fn recover_orphan_tasks_flips_running_to_paused() {

    let db = PksDb::open_memory().expect("open_memory");

    // 制造 3 个 Running 孤儿 + 2 个其它状态（不应被动）

    let mk = |id: &str, status: TaskStatus| {

        let t = MigrationTask {

            task_id: id.into(),

            name: "orphan".into(),

            source: "/tmp/x.csv".into(),

            target: "tbl".into(),

            write_mode: "append".into(),

            condition: "1=1".into(),

            status,

            rows_processed: 0,

            total_rows: 0,

            rows_skipped: 0,

            last_offset: 0,

            batch_size: 1000,

            parallelism: 4,

            buffer_mb: 64,

            memory_limit_mb: 1024,

            index_strategy: "realtime".into(),

            enable_compression: true,

            enable_vectorized_write: true,

            enable_encryption: false,

            enable_checksum: false,

            field_mappings: Vec::new(),

            created_at: chrono::Utc::now().to_rfc3339(),

            started_at: None,

            completed_at: None,

            error_message: None,

        };

        create_task(&db, &t).unwrap();

    };

    mk("orphan_1", TaskStatus::Running);

    mk("orphan_2", TaskStatus::Running);

    mk("orphan_3", TaskStatus::Running);

    mk("keep_pending", TaskStatus::Pending);

    mk("keep_done", TaskStatus::Completed);



    let recovered = recover_orphan_tasks(&db).unwrap();

    assert_eq!(recovered, 3, "应回收 3 个 Running 孤儿");



    // 3 个孤儿 → Paused

    for id in &["orphan_1", "orphan_2", "orphan_3"] {

        assert_eq!(

            get_task(&db, id).unwrap().unwrap().status,

            TaskStatus::Paused,

            "孤儿 {id} 应已翻为 Paused"

        );

    }

    // 非孤儿不动

    assert_eq!(

        get_task(&db, "keep_pending").unwrap().unwrap().status,

        TaskStatus::Pending

    );

    assert_eq!(

        get_task(&db, "keep_done").unwrap().unwrap().status,

        TaskStatus::Completed

    );



    // 二次回收应为 0（已无 Running）

    assert_eq!(recover_orphan_tasks(&db).unwrap(), 0);

}

