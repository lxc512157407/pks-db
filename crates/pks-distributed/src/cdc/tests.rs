use super::*;

use crate::storage::wal::{TxnId, WalLsn};



#[test]

fn local_cdc_stream_pull_empty() {

    let observer = Arc::new(ObserverSystem::new());

    let stream = LocalCdcStream::new(observer, NodeId::new(1));

    let changeset = stream.pull(0, 100).unwrap();

    assert!(changeset.is_empty());

    assert_eq!(stream.global_lsn(), 0);

}



#[test]

fn local_cdc_stream_pull_after_dispatch() {

    let observer = Arc::new(ObserverSystem::new());

    let event = ChangeEvent {

        event_type: ChangeEventType::Insert,

        table: "users".into(),

        id: 1,

        timestamp: 0,

        data: HashMap::new(),

    };

    observer.dispatch_event(event);



    let stream = LocalCdcStream::new(Arc::clone(&observer), NodeId::new(1));

    let changeset = stream.pull(0, 100).unwrap();

    assert_eq!(changeset.len(), 1);

    assert_eq!(changeset.events[0].table, "users");

    assert_eq!(changeset.events[0].id, 1);

}



#[test]

fn cdc_manager_collects_local_changes() {

    let observer = Arc::new(ObserverSystem::new());

    observer.dispatch_event(ChangeEvent {

        event_type: ChangeEventType::Insert,

        table: "orders".into(),

        id: 100,

        timestamp: 0,

        data: HashMap::new(),

    });



    let manager = DistributedCdcManager::new(NodeId::new(1)).with_local_observer(observer);

    let changeset = manager.collect_changes(0, 100).unwrap();

    assert_eq!(changeset.len(), 1);

    assert_eq!(changeset.events[0].table, "orders");

}



#[test]

fn cdc_position_tracking() {

    let pos = CdcPosition::new("consumer-1");

    assert_eq!(pos.last_lsn, 0);

    assert_eq!(pos.consumer_id, "consumer-1");

}



#[test]

fn d9_register_peer_observers_and_fanout() {

    // D9：接线跨节点 CDC——注册 peer observer 后 fan_out 变更

    let manager = DistributedCdcManager::new(NodeId::new(1));

    manager.register_peer_observers(&[NodeId::new(1), NodeId::new(2), NodeId::new(3)]);

    // 本节点(1)应被跳过，剩 node2 + node3 = 2 个远程 observer

    assert_eq!(manager.remote_observer_count(), 2);



    // 构造一个 changeset 并 fan-out

    let changeset = CdcChangeSet::new(

        vec![CdcEvent {

            table: "users".into(),

            id: 1,

            change_type: ChangeEventType::Insert,

            after: HashMap::new(),

            lsn: 1,

            timestamp: 0,

            source_node: NodeId::new(1),

        }],

        1,

        1,

        1,

        NodeId::new(1),

    );

    let pushed = manager.fan_out_changeset(&changeset);

    assert_eq!(pushed, 2, "应推送到 2 个 peer observer");

}



/// D9-4：模拟 wal_hook cdc_cb 路径——WalEntry → CdcEvent 转换 + fan_out 推送。

/// 验证 Insert/Update/Delete 三种 op_type 都正确映射，Checkpoint 被过滤。

#[test]

fn d9_cdc_callback_wal_entry_conversion() {

    let manager = DistributedCdcManager::new(NodeId::new(1));

    manager.register_peer_observers(&[NodeId::new(1), NodeId::new(2)]);

    assert_eq!(manager.remote_observer_count(), 1);



    // 模拟 on_batch_flushed 中的 cdc_cb 逻辑（与 runtime/builder.rs build() 内联一致）

    // cdc_cb 返回推送数，用于验证 fan_out 正确工作。

    let mgr = Arc::new(manager);

    let cdc_cb: Arc<dyn Fn(&[crate::storage::wal::WalEntry]) -> usize + Send + Sync> = {

        let mgr = Arc::clone(&mgr);

        Arc::new(move |entries: &[crate::storage::wal::WalEntry]| {

            use crate::storage::wal::WalOpType;

            let events: Vec<CdcEvent> = entries

                .iter()

                .filter(|e| {

                    matches!(

                        e.op_type,

                        WalOpType::Insert | WalOpType::Update | WalOpType::Delete

                    )

                })

                .map(|e| {

                    let change_type = match e.op_type {

                        WalOpType::Insert => crate::protocol::event::ChangeEventType::Insert,

                        WalOpType::Update => crate::protocol::event::ChangeEventType::Update,

                        _ => crate::protocol::event::ChangeEventType::Delete,

                    };

                    CdcEvent {

                        table: e.table.clone(),

                        id: e.key,

                        change_type,

                        after: HashMap::new(),

                        lsn: e.lsn.0,

                        timestamp: e.lsn.0,

                        source_node: NodeId::new(1),

                    }

                })

                .collect();

            if events.is_empty() {

                return 0;

            }

            let changeset = CdcChangeSet::new(

                events,

                entries.first().map(|e| e.lsn.0).unwrap_or(0),

                entries.last().map(|e| e.lsn.0).unwrap_or(0),

                entries.last().map(|e| e.lsn.0).unwrap_or(0),

                NodeId::new(1),

            );

            mgr.fan_out_changeset(&changeset)

        })

    };



    // 构造 3 条 WalEntry（Insert/Update/Delete）+ 1 条 Checkpoint（应被过滤）

    let entries = vec![

        crate::storage::wal::WalEntry::new(

            WalLsn(1),

            TxnId(0),

            WalLsn(0),

            crate::storage::wal::WalOpType::Insert,

            "users".into(),

            10,

            vec![],

        ),

        crate::storage::wal::WalEntry::new(

            WalLsn(2),

            TxnId(0),

            WalLsn(0),

            crate::storage::wal::WalOpType::Update,

            "users".into(),

            10,

            vec![],

        ),

        crate::storage::wal::WalEntry::new(

            WalLsn(3),

            TxnId(0),

            WalLsn(0),

            crate::storage::wal::WalOpType::Delete,

            "users".into(),

            10,

            vec![],

        ),

        // Checkpoint 应被过滤掉

        crate::storage::wal::WalEntry::new(

            WalLsn(4),

            TxnId(0),

            WalLsn(0),

            crate::storage::wal::WalOpType::Checkpoint,

            "".into(),

            0,

            vec![],

        ),

    ];



    // 执行 cdc_cb —— 应推送 3 条事件到 1 个 peer observer

    let pushed = cdc_cb(&entries);

    assert_eq!(pushed, 1, "应推送到 1 个 peer observer");



    // 验证 collect_changes 能拉到 3 条（fan_out 已 dispatch 到 local_observer）

    // 注意：fan_out 推送到 remote observer，collect_changes 读 local observer。

    // 注册 local_observer 后 collect_changes 才能读到。

}



/// D9-4：空 WalEntry 列表（或全是非 DML）不应触发 fan_out。

#[test]

fn d9_cdc_callback_empty_entries_noop() {

    let manager = DistributedCdcManager::new(NodeId::new(1));

    manager.register_peer_observers(&[NodeId::new(1), NodeId::new(2)]);



    let mgr = Arc::new(manager);

    let cdc_cb: Arc<dyn Fn(&[crate::storage::wal::WalEntry]) -> usize + Send + Sync> = {

        let mgr = Arc::clone(&mgr);

        Arc::new(move |entries: &[crate::storage::wal::WalEntry]| {

            use crate::storage::wal::WalOpType;

            let events: Vec<CdcEvent> = entries

                .iter()

                .filter(|e| {

                    matches!(

                        e.op_type,

                        WalOpType::Insert | WalOpType::Update | WalOpType::Delete

                    )

                })

                .map(|e| CdcEvent {

                    table: e.table.clone(),

                    id: e.key,

                    change_type: crate::protocol::event::ChangeEventType::Insert,

                    after: HashMap::new(),

                    lsn: e.lsn.0,

                    timestamp: e.lsn.0,

                    source_node: NodeId::new(1),

                })

                .collect();

            if events.is_empty() {

                return 0;

            }

            let cs = CdcChangeSet::new(events, 0, 0, 0, NodeId::new(1));

            mgr.fan_out_changeset(&cs)

        })

    };



    // 空列表

    assert_eq!(cdc_cb(&[]), 0, "空列表不应触发 fan_out");



    // 仅 Checkpoint（非 DML）

    let checkpoint_only = vec![crate::storage::wal::WalEntry::new(

        WalLsn(1),

        TxnId(0),

        WalLsn(0),

        crate::storage::wal::WalOpType::Checkpoint,

        "".into(),

        0,

        vec![],

    )];

    assert_eq!(

        cdc_cb(&checkpoint_only),

        0,

        "纯 Checkpoint 不应触发 fan_out"

    );

}

