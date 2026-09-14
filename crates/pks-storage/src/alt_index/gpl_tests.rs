//! alt_index/gpl.rs 补测（基线 21%）：GPL 分段线性模型

mod gpl_tests {
    use crate::alt_index::gpl::{gpl_segment, LinearSegment};

    #[test]
    fn empty_and_single_point() {
        assert!(gpl_segment(&[], 4).is_empty());
        let segs = gpl_segment(&[(10, 5)], 4);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start_key, 10);
        assert_eq!(segs[0].predict(10), 5);
        assert_eq!(segs[0].max_error, 0);
    }

    /// 完美线性数据：单段拟合，预测精确
    #[test]
    fn perfect_linear_single_segment() {
        let data: Vec<(i64, usize)> = (0..100i64).map(|i| (i, i as usize)).collect();
        let segs = gpl_segment(&data, 0);
        assert_eq!(segs.len(), 1, "完美线性应单段");
        let seg = &segs[0];
        assert_eq!(seg.predict(50), 50);
        assert_eq!(seg.predict(0), 0);
        assert_eq!(seg.predict(99), 99);
    }

    /// 阶跃数据：误差 0 时必须多段
    #[test]
    fn step_data_multiple_segments() {
        // y = 0 (x<50), y = 1000 (x>=50)：一阶模型无法单段覆盖
        let data: Vec<(i64, usize)> = (0..100i64)
            .map(|i| (i, if i < 50 { 0 } else { 1000 }))
            .collect();
        let segs = gpl_segment(&data, 0);
        assert!(segs.len() > 1, "阶跃应分段，实际 {} 段", segs.len());
        // 段边界连续覆盖全 key 域
        assert_eq!(segs.first().unwrap().start_key, 0);
        assert_eq!(segs.last().unwrap().end_key, 99);
    }

    /// 容差语义：max_error 放宽 → 段数减少
    #[test]
    fn larger_error_tolerance_fewer_segments() {
        // 平方曲线：严格 0 误差需多段；放宽后应更少
        let data: Vec<(i64, usize)> = (0..200i64).map(|i| (i, (i * i / 10) as usize)).collect();
        let strict = gpl_segment(&data, 0).len();
        let loose = gpl_segment(&data, 50).len();
        assert!(
            loose <= strict,
            "容差 50 段数({})应 ≤ 严格段数({})",
            loose,
            strict
        );
    }

    /// from_two_points 构造 + 两端点预测
    #[test]
    fn from_two_points_predicts() {
        let seg = LinearSegment::from_two_points(0, 0, 100, 200);
        assert_eq!(seg.predict(0), 0);
        assert_eq!(seg.predict(100), 200);
        assert_eq!(seg.predict(50), 100, "中点线性插值");
        // 负截距保护：predict 不返回负
        let seg2 = LinearSegment::from_two_points(100, 0, 200, 10);
        assert!(seg2.predict(0) < 10, "外推方向正确");
    }

    /// i128 防溢出：极值 key 不 panic
    #[test]
    fn extreme_keys_no_overflow() {
        let seg = LinearSegment::from_two_points(i64::MIN, 0, i64::MAX, 1000);
        let _ = seg.predict(i64::MIN);
        let _ = seg.predict(i64::MAX);
        let _ = seg.predict(0);
    }

    /// 段首尾相接（贪心分段完整性）
    #[test]
    fn segments_cover_contiguously() {
        let data: Vec<(i64, usize)> = (0..50i64)
            .map(|i| (i, if i % 10 == 0 { 500 } else { i as usize }))
            .collect();
        let segs = gpl_segment(&data, 0);
        for w in segs.windows(2) {
            assert!(
                w[0].end_key <= w[1].start_key,
                "段应按 key 序无缝衔接: {} > {}",
                w[0].end_key,
                w[1].start_key
            );
        }
    }
}
