//! pax_incremental::double_buffer 覆盖率驱动集成测试
//!
//! 覆盖 DoubleBuffer<T> 泛型双缓冲管理器的全部 public API：
//! - new / read（Normal + Checkpointing 两分支）/ write
//! - begin_checkpoint（clone active→stable + state 切换 + count 递增）
//! - end_checkpoint（释放 stable + state 回归）
//! - state() / checkpoint_count()
//! - DoubleBufferState derive（Debug/Clone/Copy/PartialEq）
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::collections::HashMap;

use pks_db::storage::pax_incremental::{DoubleBuffer, DoubleBufferState};

/// new 初始化：state=Normal，checkpoint_count=0，read 返回初始值。
#[test]
fn double_buffer_new_initializes_normal_state() {
    // Arrange + Act
    let buf: DoubleBuffer<i32> = DoubleBuffer::new(42);

    // Assert
    assert_eq!(buf.state(), DoubleBufferState::Normal);
    assert_eq!(buf.checkpoint_count(), 0);
    assert_eq!(buf.read(|v| *v), 42, "read 应返回初始值");
}

/// read 在 Normal 状态读 active 缓冲区。
#[test]
fn double_buffer_read_normal_reads_active() {
    // Arrange
    let buf: DoubleBuffer<Vec<i32>> = DoubleBuffer::new(vec![1, 2, 3]);

    // Act — read 返回 active 数据
    let len = buf.read(|v| v.len());

    // Assert
    assert_eq!(len, 3);
}

/// write 修改 active 缓冲区，read 立即可见。
#[test]
fn double_buffer_write_modifies_active_visible_to_read() {
    // Arrange
    let buf: DoubleBuffer<Vec<i32>> = DoubleBuffer::new(vec![]);

    // Act — write 追加数据
    let pushed = buf.write(|v| {
        v.push(10);
        v.push(20);
        v.len()
    });

    // Assert
    assert_eq!(pushed, 2);
    assert_eq!(buf.read(|v| v.clone()), vec![10, 20]);
}

/// begin_checkpoint 返回 active 快照，state 切换为 Checkpointing，count 递增。
#[test]
fn double_buffer_begin_checkpoint_returns_snapshot_and_switches_state() {
    // Arrange
    let buf: DoubleBuffer<Vec<i32>> = DoubleBuffer::new(vec![1, 2, 3]);

    // Act
    let snapshot = buf.begin_checkpoint();

    // Assert
    assert_eq!(snapshot, vec![1, 2, 3], "快照应为 active 当前值");
    assert_eq!(buf.state(), DoubleBufferState::Checkpointing);
    assert_eq!(buf.checkpoint_count(), 1);
}

/// read 在 Checkpointing 状态读 stable 快照（不受 write 影响）。
#[test]
fn double_buffer_read_checkpointing_reads_stable_snapshot() {
    // Arrange
    let buf: DoubleBuffer<Vec<i32>> = DoubleBuffer::new(vec![1, 2, 3]);
    buf.begin_checkpoint();

    // Act — checkpoint 后 write 修改 active
    buf.write(|v| {
        v.clear();
        v.push(99);
    });

    // Assert — read 读 stable 快照（checkpoint 时的值），不是 active 最新值
    let read_val = buf.read(|v| v.clone());
    assert_eq!(
        read_val,
        vec![1, 2, 3],
        "Checkpointing 时 read 应读 stable 快照，而非 active 最新值"
    );
}

/// end_checkpoint 释放 stable，state 回归 Normal，read 恢复读 active。
#[test]
fn double_buffer_end_checkpoint_restores_normal_and_reads_active() {
    // Arrange
    let buf: DoubleBuffer<Vec<i32>> = DoubleBuffer::new(vec![1]);
    buf.begin_checkpoint();
    buf.write(|v| v.push(99)); // active 变为 [1, 99]

    // Act — 结束 checkpoint
    buf.end_checkpoint();

    // Assert
    assert_eq!(buf.state(), DoubleBufferState::Normal);
    assert_eq!(
        buf.read(|v| v.clone()),
        vec![1, 99],
        "Normal 后 read 应读 active 最新值"
    );
}

/// 多次 begin/end checkpoint 循环，checkpoint_count 累加。
#[test]
fn double_buffer_multiple_checkpoint_cycles_increment_count() {
    // Arrange
    let buf: DoubleBuffer<i32> = DoubleBuffer::new(0);

    // Act — 3 轮 checkpoint
    for _i in 0..3 {
        buf.begin_checkpoint();
        assert_eq!(buf.state(), DoubleBufferState::Checkpointing);
        buf.end_checkpoint();
        assert_eq!(buf.state(), DoubleBufferState::Normal);
    }

    // Assert
    assert_eq!(buf.checkpoint_count(), 3);
}

/// begin_checkpoint 快照独立于后续 write（深拷贝语义）。
#[test]
fn double_buffer_snapshot_is_independent_of_writes() {
    // Arrange
    let buf: DoubleBuffer<Vec<i32>> = DoubleBuffer::new(vec![1, 2, 3]);

    // Act — 快照后修改 active
    let snapshot = buf.begin_checkpoint();
    buf.write(|v| {
        v.push(4);
        v.push(5);
    });

    // Assert — 快照不受影响
    assert_eq!(snapshot, vec![1, 2, 3]);
    // stable 读也是快照值
    assert_eq!(buf.read(|v| v.clone()), vec![1, 2, 3]);
    // end_checkpoint 后读 active 最新值
    buf.end_checkpoint();
    assert_eq!(buf.read(|v| v.clone()), vec![1, 2, 3, 4, 5]);
}

/// write 返回闭包结果（FnOnce 透传）。
#[test]
fn double_buffer_write_returns_closure_result() {
    // Arrange
    let buf: DoubleBuffer<HashMap<i32, String>> = DoubleBuffer::new(HashMap::new());

    // Act — write 返回插入是否成功
    let inserted = buf.write(|m| {
        m.insert(1, "hello".to_string()).is_none() // 新键返回 None
    });

    // Assert
    assert!(inserted, "新键插入应返回 true（旧值 None）");
    assert_eq!(buf.read(|m| m.get(&1).cloned()), Some("hello".to_string()));
}

/// read 返回闭包结果（FnOnce 透传），支持复杂计算。
#[test]
fn double_buffer_read_returns_closure_result() {
    // Arrange
    let buf: DoubleBuffer<Vec<i32>> = DoubleBuffer::new(vec![1, 2, 3, 4, 5]);

    // Act — read 计算 sum
    let sum = buf.read(|v| v.iter().sum::<i32>());

    // Assert
    assert_eq!(sum, 15);
}

/// 字符串类型 T（验证泛型对 String 类型工作）。
#[test]
fn double_buffer_works_with_string_type() {
    // Arrange
    let buf: DoubleBuffer<String> = DoubleBuffer::new("hello".to_string());

    // Act
    buf.write(|s| s.push_str(" world"));
    let snapshot = buf.begin_checkpoint();
    buf.write(|s| s.push_str("!"));

    // Assert
    assert_eq!(snapshot, "hello world");
    assert_eq!(buf.read(|s| s.clone()), "hello world"); // Checkpointing 读 stable
    buf.end_checkpoint();
    assert_eq!(buf.read(|s| s.clone()), "hello world!");
}

/// DoubleBufferState PartialEq/Clone/Copy/Debug 全部可用。
#[test]
fn double_buffer_state_derives_work_correctly() {
    // Arrange + Act + Assert
    let normal = DoubleBufferState::Normal;
    let checkpointing = DoubleBufferState::Checkpointing;

    // PartialEq
    assert_eq!(normal, DoubleBufferState::Normal);
    assert_ne!(normal, checkpointing);

    // Clone
    assert_eq!(normal.clone(), normal);
    assert_eq!(checkpointing.clone(), checkpointing);

    // Copy（赋值后原值仍有效）
    let copied = checkpointing;
    assert_eq!(copied, checkpointing);
    assert_eq!(checkpointing, DoubleBufferState::Checkpointing);

    // Debug
    assert!(format!("{:?}", normal).contains("Normal"));
    assert!(format!("{:?}", checkpointing).contains("Checkpointing"));
}

/// 并发安全：多线程交替 read/write 不 panic（基础冒烟）。
#[test]
fn double_buffer_concurrent_read_write_no_panic() {
    use std::sync::Arc;
    use std::thread;

    // Arrange
    let buf: Arc<DoubleBuffer<u64>> = Arc::new(DoubleBuffer::new(0));
    let mut handles = Vec::new();

    // Act — 多线程并发 read + write
    for _ in 0..4 {
        let b = Arc::clone(&buf);
        handles.push(thread::spawn(move || {
            for _ in 0..100 {
                b.write(|v| *v = v.wrapping_add(1));
                let _ = b.read(|v| *v);
            }
        }));
    }
    for h in handles {
        h.join().expect("线程不应 panic");
    }

    // Assert — 无 panic，值被修改
    let final_val = buf.read(|v| *v);
    assert_eq!(final_val, 400, "4 线程 × 100 次写 = 400");
}

/// 连续 begin_checkpoint 不 end（多次快照），stable 被最新覆盖。
#[test]
fn double_buffer_consecutive_begin_checkpoint_overwrites_stable() {
    // Arrange
    let buf: DoubleBuffer<Vec<i32>> = DoubleBuffer::new(vec![1]);

    // Act — 第一次 checkpoint
    let snap1 = buf.begin_checkpoint();
    buf.write(|v| v.push(2));

    // 第二次 checkpoint（未 end）
    let snap2 = buf.begin_checkpoint();

    // Assert — snap2 是第二次时的 active 快照 [1,2]，stable 也是 [1,2]
    assert_eq!(snap1, vec![1]);
    assert_eq!(snap2, vec![1, 2]);
    assert_eq!(buf.read(|v| v.clone()), vec![1, 2], "read 应读最新 stable");
    assert_eq!(buf.checkpoint_count(), 2);
}

/// 覆盖 read() 防御路径：Checkpointing 状态但 stable=None（回退读 active）
///
/// 此场景仅在显式构造或并发竞争时可达。
/// 强制 state=true + stable=None 后 read 应回退到 active。
#[test]
fn read_defensive_fallback_when_checkpointing_but_stable_none() {
    let buf = DoubleBuffer::new(vec![42]);
    // 先用 begin_checkpoint 创建正常状态，然后 end_checkpoint
    let _snap = buf.begin_checkpoint();
    buf.end_checkpoint();

    // 显式构造：state=Checkpointing 但 stable=None
    buf._test_force_checkpointing_empty_stable();
    assert_eq!(buf.state(), DoubleBufferState::Checkpointing);

    // read 应回退读 active（而非 panic）
    let val = buf.read(|v| v.clone());
    assert_eq!(val, vec![42], "stable=None 时应回退读 active");
}
