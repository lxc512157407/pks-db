#![allow(clippy::cognitive_complexity)]
//! Plan 18 P2.0 Golden Test — GPU 模块功能保全基线
//!
//! 固定输入→固定输出断言，确保 Phase 2（Vulkan 外迁 pks-gpu-backend）后功能等价。
//!
//! 设计原则：所有算法测试通过 CpuExecutor 调用，直接走 CPU 路径，
//! 不触发 Vulkan 初始化（避免无 GPU 环境下的驱动崩溃）。
//! 纯 Rust 抽象层（BufferPoolCore/FenceSyncCore）直接测试。
//!
//! 覆盖维度：
//! - G1: L2 距离计算（CPU 路径，确定性）
//! - G2: BM25 批量评分（公式验证）
//! - G3: 列式扫描过滤（Eq/Gt 多条件 AND）
//! - G4: 批量插入二进制序列化（格式冻结）
//! - G5: BufferPoolCore 池化命中/回收（纯 Rust 池化算法）
//! - G6: FenceSyncCore 状态机（submit→signal→gc 生命周期）

// TODO(GPU K5 重构): BufferPoolCore/BufferSizeClass 已移除（改为 VulkanBufferPool 精确 size key，无 size class）。
// 下方 G5 两个用例需按新 VulkanBufferPool API 重写，暂时 cfg 关闭以不阻塞覆盖率。
use pks_db::storage::gpu::fence_sync::{FenceState, FenceSyncCore};
use pks_db::storage::gpu::{
    BatchInsertInput, Bm25BatchInput, Bm25BatchParams, ColumnFilterInput, CpuExecutor, FilterOp,
    FilterValue, GpuExecutor,
};

// 所有 pub(crate) CPU 核心函数通过 CpuExecutor trait 间接调用，避免集成测试可见性限制。

// === G1: L2 欧氏距离 ===

/// G1: L2 欧氏距离 — 固定 3 维 2 向量
///
/// query=(1,2,3), data=[(4,5,6), (0,0,0)]
/// 距离 1: sqrt((4-1)^2+(5-2)^2+(6-3)^2) = sqrt(27) ≈ 5.196152
/// 距离 2: sqrt(1+4+9) = sqrt(14) ≈ 3.741657
#[test]
fn golden_l2_distance_two_vectors() {
    // Arrange
    let cpu = CpuExecutor;
    let query = vec![1.0f32, 2.0, 3.0];
    let data = vec![4.0f32, 5.0, 6.0, 0.0, 0.0, 0.0];
    let dim = 3;

    // Act
    let distances = cpu.batch_distance(&query, &data, dim);

    // Assert — f32 容差 1e-5（sqrt 舍入差异约 2 ULP）
    assert_eq!(distances.len(), 2, "应返回 2 个距离值");
    let expected_d1: f32 = (27.0f32).sqrt();
    let expected_d2: f32 = (14.0f32).sqrt();
    assert!(
        (distances[0] - expected_d1).abs() < 1e-5,
        "d1 应为 sqrt(27)≈{}, 实际 {}",
        expected_d1,
        distances[0]
    );
    assert!(
        (distances[1] - expected_d2).abs() < 1e-5,
        "d2 应为 sqrt(14)≈{}, 实际 {}",
        expected_d2,
        distances[1]
    );
}

/// G1b: L2 距离边界 — data 为空返回空向量
#[test]
fn golden_l2_distance_empty_data_returns_empty() {
    let cpu = CpuExecutor;
    let distances = cpu.batch_distance(&[1.0, 2.0, 3.0], &[], 3);
    assert!(distances.is_empty(), "data 为空时应返回空向量");
}

/// G1c: L2 距离边界 — query=自身距离为 0
#[test]
fn golden_l2_distance_self_is_zero() {
    let cpu = CpuExecutor;
    let v = vec![3.0f32, 4.0, 5.0];
    let distances = cpu.batch_distance(&v, &v, 3);
    assert_eq!(distances.len(), 1);
    assert!(
        distances[0].abs() < 1e-5,
        "自反性：向量到自身距离为 0，实际 {}",
        distances[0]
    );
}

// === G2: BM25 批量评分 ===

/// G2: BM25 评分 — 单文档固定参数，公式直接验证
///
/// 公式：score = idf * (tf*(k1+1)) / (tf + k1*(1-b + b*dl/avgdl))
/// 参数：tf=2.0, dl=100, k1=1.2, b=0.75, avgdl=100, idf=1.5
/// dl/avgdl=1.0, 所以 norm=1-0.75+0.75*1=1.0
/// score = 1.5 * (2*2.2) / (2 + 1.2*1.0) = 1.5*4.4/3.2 = 6.6/3.2 = 2.0625
#[test]
fn golden_bm25_single_doc_formula() {
    // Arrange
    let cpu = CpuExecutor;
    let input = Bm25BatchInput {
        tf: vec![2.0f32],
        doc_len: vec![100.0f32],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 100.0,
        idf: 1.5,
    };

    // Act
    let scores = cpu.batch_bm25_score(&input, &params);

    // Assert
    assert_eq!(scores.len(), 1);
    let expected = 1.5f32 * (2.0 * 2.2) / (2.0 + 1.2 * 1.0);
    assert!(
        (scores[0] - expected).abs() < 1e-5,
        "BM25 公式：期望 {}, 实际 {}",
        expected,
        scores[0]
    );
}

/// G2b: BM25 评分 — tf=0 时 score=0
#[test]
fn golden_bm25_zero_tf_gives_zero_score() {
    let cpu = CpuExecutor;
    let input = Bm25BatchInput {
        tf: vec![0.0f32],
        doc_len: vec![50.0f32],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 100.0,
        idf: 1.5,
    };
    let scores = cpu.batch_bm25_score(&input, &params);
    assert_eq!(scores.len(), 1);
    assert!(
        scores[0].abs() < 1e-5,
        "tf=0 时 score=0，实际 {}",
        scores[0]
    );
}

// === G3: 列式扫描过滤 ===

/// G3: 列式扫描过滤 — 数值列 Gt 过滤
///
/// 5 行年龄：[18, 25, 30, 16, 42]，过滤 age > 20 → 命中行 1,2,4 (25,30,42)
#[test]
fn golden_scan_filter_numeric_gt() {
    let cpu = CpuExecutor;
    let columns = vec![ColumnFilterInput {
        column: "age".to_string(),
        values: vec![18.0, 25.0, 30.0, 16.0, 42.0],
        op: FilterOp::Gt(FilterValue::Float(20.0)),
        str_values: None,
    }];
    let result = cpu.scan_filter(&columns, 5);
    assert_eq!(result.count, 3, "age>20 应命中 3 行");
    assert_eq!(result.row_indices, vec![1u32, 2, 4]);
}

/// G3b: 列式扫描过滤 — 字符串列 Eq 过滤
///
/// 3 行城市：["Beijing", "Shanghai", "Beijing"]，过滤 city="Beijing" → 命中行 0,2
#[test]
fn golden_scan_filter_string_eq() {
    let cpu = CpuExecutor;
    let columns = vec![ColumnFilterInput {
        column: "city".to_string(),
        values: vec![0.0, 0.0, 0.0],
        op: FilterOp::Eq(FilterValue::Str("Beijing".to_string())),
        str_values: Some(vec![
            "Beijing".to_string(),
            "Shanghai".to_string(),
            "Beijing".to_string(),
        ]),
    }];
    let result = cpu.scan_filter(&columns, 3);
    assert_eq!(result.count, 2);
    assert_eq!(result.row_indices, vec![0u32, 2]);
}

/// G3c: 列式扫描过滤 — 多列 AND 组合
///
/// age>18 AND city="Beijing"
/// 行 0: age=18→false; 行 1: city=Shanghai→false; 行 2: age=25+Beijing→true; 行 3: age=16→false
#[test]
fn golden_scan_filter_multi_column_and() {
    let cpu = CpuExecutor;
    let columns = vec![
        ColumnFilterInput {
            column: "age".to_string(),
            values: vec![18.0, 30.0, 25.0, 16.0],
            op: FilterOp::Gt(FilterValue::Float(18.0)),
            str_values: None,
        },
        ColumnFilterInput {
            column: "city".to_string(),
            values: vec![0.0, 0.0, 0.0, 0.0],
            op: FilterOp::Eq(FilterValue::Str("Beijing".to_string())),
            str_values: Some(vec![
                "Beijing".to_string(),
                "Shanghai".to_string(),
                "Beijing".to_string(),
                "Beijing".to_string(),
            ]),
        },
    ];
    let result = cpu.scan_filter(&columns, 4);
    assert_eq!(result.count, 1, "age>18 AND city=Beijing 仅命中行 2");
    assert_eq!(result.row_indices, vec![2u32]);
}

// === G4: 批量插入序列化 ===

/// G4: 批量插入序列化 — 二进制格式冻结
///
/// 格式（executor.rs write_insert_header + batch_insert_serialize_cpu）：
/// - 4B version = 1u32 LE
/// - 4B table_name_len LE + UTF-8 bytes
/// - 4B column_count LE
/// - 对每列：4B col_name_len LE + UTF-8 bytes
/// - 4B row_count LE
/// - 对每行：4B row_len LE + row bytes
#[test]
fn golden_batch_insert_serialization_format() {
    let cpu = CpuExecutor;
    let input = BatchInsertInput {
        table: "t".to_string(),
        rows: vec![vec![0x01, 0x02], vec![0x03]],
        columns: vec!["a".to_string()],
    };
    let result = cpu.batch_insert_serialize(&input);

    assert_eq!(result.inserted, 2);
    let bytes = &result.serialized;

    // version = 1 LE
    assert_eq!(&bytes[0..4], &1u32.to_le_bytes());
    // table_name_len = 1
    assert_eq!(&bytes[4..8], &1u32.to_le_bytes());
    // table_name = b"t"
    assert_eq!(bytes[8], b't');
    // column_count = 1
    assert_eq!(&bytes[9..13], &1u32.to_le_bytes());
    // col_name_len = 1
    assert_eq!(&bytes[13..17], &1u32.to_le_bytes());
    // col_name = b"a"
    assert_eq!(bytes[17], b'a');
    // row_count = 2
    assert_eq!(&bytes[18..22], &2u32.to_le_bytes());
    // row 0 len = 2
    assert_eq!(&bytes[22..26], &2u32.to_le_bytes());
    assert_eq!(&bytes[26..28], &[0x01, 0x02]);
    // row 1 len = 1
    assert_eq!(&bytes[28..32], &1u32.to_le_bytes());
    assert_eq!(bytes[32], 0x03);
    // 总长度
    assert_eq!(bytes.len(), 33, "序列化总长度应为 33 字节");
}

// === G5: BufferPoolCore 池化（旧 size-class API，GPU K5 重构后已废弃）===

/// G5: BufferPoolCore 池化 — acquire/reuse/release/clear 全链路
#[cfg(any())] // TODO: 重写为 VulkanBufferPool (try_acquire/release/drain_all)
#[test]
fn golden_buffer_pool_acquire_reuse_release() {
    let mut pool = BufferPoolCore::new(); // max_per_class=8

    // 首次 acquire → 新分配（alloc_count=1, reuse=0）
    let b1 = pool.acquire(100); // Tiny (≤1KB)
    assert_eq!(pool.stats().alloc_count, 1);
    assert_eq!(pool.stats().reuse_count, 0);
    assert_eq!(b1.class, BufferSizeClass::Tiny);

    // release 归还
    pool.release(b1);
    assert_eq!(pool.free_pool[&b1.class].len(), 1);

    // 再次 acquire 同级别 → 命中复用（alloc=1, reuse=1）
    let b2 = pool.acquire(100);
    assert_eq!(pool.stats().alloc_count, 1, "应复用归还的 buffer");
    assert_eq!(pool.stats().reuse_count, 1);
    assert_eq!(b2.id, b1.id, "复用 buffer ID 应相同");

    // clear 后池为空
    pool.release(b2);
    pool.clear();
    assert!(pool.free_pool.is_empty(), "clear 后空闲池应清空");
}

/// G5b: BufferPoolCore 分级正确（边界值）
#[cfg(any())] // TODO: 新 VulkanBufferPool 无 size class，此用例需重新设计
#[test]
fn golden_buffer_pool_size_class_boundaries() {
    assert_eq!(BufferSizeClass::classify(0), BufferSizeClass::Tiny);
    assert_eq!(BufferSizeClass::classify(1024), BufferSizeClass::Tiny);
    assert_eq!(BufferSizeClass::classify(1025), BufferSizeClass::Small);
    assert_eq!(BufferSizeClass::classify(65536), BufferSizeClass::Small);
    assert_eq!(BufferSizeClass::classify(65537), BufferSizeClass::Medium);
    assert_eq!(BufferSizeClass::classify(16_777_217), BufferSizeClass::Huge);
    assert_eq!(BufferSizeClass::Tiny.capacity(), 1024);
    assert_eq!(BufferSizeClass::Huge.capacity(), 268_435_456);
}

// === G6: FenceSyncCore 状态机 ===

/// G6: FenceSyncCore 状态机 — submit→signal→wait→gc 全链路
#[test]
fn golden_fence_sync_state_machine() {
    let mut fs = FenceSyncCore::new();
    let callback_fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cb_flag = callback_fired.clone();

    // submit 2 个 op
    let op1 = fs.submit(Some(Box::new(move |_result| {
        cb_flag.store(true, std::sync::atomic::Ordering::SeqCst);
    })));
    let op2 = fs.submit(None);
    assert_eq!(op1, 0);
    assert_eq!(op2, 1);
    assert_eq!(fs.pending_count(), 2);
    assert_eq!(fs.op_state(op1), Some(FenceState::Unsigned));

    // unsigned_count → 2 个 Unsigned 未完成
    assert_eq!(fs.unsigned_count(), 2, "两个 op 都是 Unsigned");

    // signal op1
    assert!(fs.signal_complete(op1));
    assert_eq!(fs.op_state(op1), Some(FenceState::Signed));
    assert!(
        callback_fired.load(std::sync::atomic::Ordering::SeqCst),
        "回调应在 signal 时触发"
    );
    assert_eq!(fs.unsigned_count(), 1, "1 个 Signed + 1 个 Unsigned");

    // signal op2
    assert!(fs.signal_complete(op2));
    assert_eq!(fs.unsigned_count(), 0, "全部 Signed");
    assert_eq!(fs.completed_count(), 2);

    // gc 清理已完成
    let gc_count = fs.gc_completed();
    assert_eq!(gc_count, 2);
    assert_eq!(fs.pending_count(), 0);

    // signal 不存在的 op → false
    assert!(!fs.signal_complete(999));
    assert_eq!(fs.op_state(999), None);
}

/// G6b: FenceSyncCore 默认构造等价 new()
#[test]
fn golden_fence_sync_default_eq_new() {
    let fs_default = FenceSyncCore::default();
    let fs_new = FenceSyncCore::new();
    assert_eq!(fs_default.pending_count(), fs_new.pending_count());
    assert_eq!(fs_default.completed_count(), fs_new.completed_count());
}
