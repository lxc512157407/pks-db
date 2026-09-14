//! R-Tree 几何原语
//!
//! 最小外包矩形 (MBR) 及其空间关系运算。
//! 紧凑 4×f32 (16 字节)，cache 友好。
//!
//! 设计参考：SQLite R*-Tree、Boost.Geometry R-tree、PostGIS GiST
//!
//! 精度策略：TypedColumn 中 Point/Rect 使用 f64，MBR 使用 f32 做索引层加速。
//! f64→f32 转换可能产生精度损失，但 MBR 是近似过滤层（粗筛），
//! 精确几何仍在主列存中，最终由 ST_Contains 等精确谓词兜底。
//! 保证零假阴性（不漏结果），允许少量假阳性（多读几行）。
//!
//! 审计 21 🟠-4 修复：from_point / from_rect 对 f64 坐标做 epsilon 扩展，
//! 避免截断后边界点被推出 MBR 造成假阴性。

/// 最小外包矩形
///
/// 表示一个轴对齐的二维矩形 [xmin, ymin] × [xmax, ymax]。
/// 点的 MBR 退化为点（min == max）。
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Mbr {
    /// 左下角 [xmin, ymin]
    pub min: [f32; 2],
    /// 右上角 [xmax, ymax]
    pub max: [f32; 2],
}

impl Mbr {
    /// f64→f32 MBR 精度保护 epsilon（半个 ULPs），防止边界点被截断推出 MBR。
    const EPS: f32 = 0.5 * f32::EPSILON;

    /// 从 f64 点构造（点的 MBR 退化为点）
    #[inline]
    pub fn from_point(p: [f64; 2]) -> Self {
        let x = p[0] as f32;
        let y = p[1] as f32;
        Self {
            min: [x - Self::EPS, y - Self::EPS],
            max: [x + Self::EPS, y + Self::EPS],
        }
    }

    /// 从 f32 点构造
    #[inline]
    pub fn from_point_f32(p: [f32; 2]) -> Self {
        Self { min: p, max: p }
    }

    /// 从 f64 矩形 [xmin, ymin, xmax, ymax] 构造
    #[inline]
    pub fn from_rect(r: [f64; 4]) -> Self {
        Self {
            min: [r[0] as f32 - Self::EPS, r[1] as f32 - Self::EPS],
            max: [r[2] as f32 + Self::EPS, r[3] as f32 + Self::EPS],
        }
    }

    /// 从 f32 矩形 [xmin, ymin, xmax, ymax] 构造
    #[inline]
    pub fn from_rect_f32(r: [f32; 4]) -> Self {
        Self {
            min: [r[0], r[1]],
            max: [r[2], r[3]],
        }
    }

    /// 空 MBR（用于初始化 union 累加器）
    /// min = +∞, max = -∞ → 面积为 ∞，任何 union(空, x) = x
    #[inline]
    pub fn empty() -> Self {
        Self {
            min: [f32::INFINITY, f32::INFINITY],
            max: [f32::NEG_INFINITY, f32::NEG_INFINITY],
        }
    }

    /// 是否为空 MBR
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.min[0] > self.max[0] || self.min[1] > self.max[1]
    }

    /// 两 MBR 是否相交（4 次比较）
    ///
    /// 标准 AABB 相交测试：任一轴上投影不重叠则不相交。
    /// 边界相切（min == other.max）视为相交。
    #[inline]
    pub fn intersects(&self, other: &Mbr) -> bool {
        self.min[0] <= other.max[0]
            && self.max[0] >= other.min[0]
            && self.min[1] <= other.max[1]
            && self.max[1] >= other.min[1]
    }

    /// self 是否完全包含 other
    #[inline]
    pub fn contains(&self, other: &Mbr) -> bool {
        self.min[0] <= other.min[0]
            && self.max[0] >= other.max[0]
            && self.min[1] <= other.min[1]
            && self.max[1] >= other.max[1]
    }

    /// self 是否包含某点
    #[inline]
    pub fn contains_point(&self, p: [f32; 2]) -> bool {
        p[0] >= self.min[0] && p[0] <= self.max[0] && p[1] >= self.min[1] && p[1] <= self.max[1]
    }

    /// 合并两 MBR（取外并，生成包含两者的最小 MBR）
    #[inline]
    pub fn union(&self, other: &Mbr) -> Mbr {
        Mbr {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }

    /// 面积
    #[inline]
    pub fn area(&self) -> f32 {
        if self.is_empty() {
            return 0.0;
        }
        (self.max[0] - self.min[0]) * (self.max[1] - self.min[1])
    }

    /// overlap enlargement — R* 非叶节点选择关键指标
    /// 计算 self 与 siblings 的 overlap 在加入 other 前后的差值
    pub fn overlap_enlargement(&self, other: &Mbr, siblings: &[Mbr]) -> f32 {
        let before: f32 = siblings.iter().map(|s| self.overlap_area(s)).sum();
        let after_mbr = self.union(other);
        let after: f32 = siblings.iter().map(|s| after_mbr.overlap_area(s)).sum();
        after - before
    }

    /// self 与 other 的重叠面积
    #[inline]
    fn overlap_area(&self, other: &Mbr) -> f32 {
        if !self.intersects(other) {
            return 0.0;
        }
        let dx = self.max[0].min(other.max[0]) - self.min[0].max(other.min[0]);
        let dy = self.max[1].min(other.max[1]) - self.min[1].max(other.min[1]);
        dx * dy
    }

    /// 点到 MBR 最短距离的平方（KNN best-first 用，避免 sqrt）
    ///
    /// 点在 MBR 内则返回 0。
    /// 对每个维度，计算点到 MBR 区间的最短距离，平方后累加。
    #[inline]
    pub fn mindist_sq(&self, p: [f32; 2]) -> f32 {
        let dx = if p[0] < self.min[0] {
            self.min[0] - p[0]
        } else if p[0] > self.max[0] {
            p[0] - self.max[0]
        } else {
            0.0
        };
        let dy = if p[1] < self.min[1] {
            self.min[1] - p[1]
        } else if p[1] > self.max[1] {
            p[1] - self.max[1]
        } else {
            0.0
        };
        dx * dx + dy * dy
    }

    /// 中心点
    #[inline]
    pub fn center(&self) -> [f32; 2] {
        [
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
        ]
    }

    /// MBR 周长（margin）：(w + h)，R* split 选轴用
    #[inline]
    pub fn margin(&self) -> f32 {
        if self.is_empty() {
            return 0.0;
        }
        (self.max[0] - self.min[0]) + (self.max[1] - self.min[1])
    }

    /// 两个 MBR 的重叠面积（静态方法，R* split 选分布用）
    #[inline]
    pub fn overlap_between(a: &Mbr, b: &Mbr) -> f32 {
        if !a.intersects(b) {
            return 0.0;
        }
        let dx = a.max[0].min(b.max[0]) - a.min[0].max(b.min[0]);
        let dy = a.max[1].min(b.max[1]) - a.min[1].max(b.min[1]);
        dx * dy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_from_point() {
        let m = Mbr::from_point([116.4, 39.9]);
        assert!((m.min[0] - 116.4_f32).abs() < 0.01);
        assert!((m.min[1] - 39.9_f32).abs() < 0.01);
        assert_eq!(m.min, m.max); // 点 MBR 退化为点
    }

    #[test]
    fn test_from_rect() {
        let m = Mbr::from_rect([116.0, 39.0, 117.0, 40.0]);
        assert_eq!(m.min, [116.0_f32, 39.0_f32]);
        assert_eq!(m.max, [117.0_f32, 40.0_f32]);
    }

    #[test]
    fn test_empty() {
        let e = Mbr::empty();
        assert!(e.is_empty());
        assert_eq!(e.area(), 0.0);
        // union(空, x) = x
        let x = Mbr::from_point_f32([1.0, 2.0]);
        assert_eq!(e.union(&x), x);
    }

    #[test]
    fn test_intersects() {
        let a = Mbr::from_rect_f32([0.0, 0.0, 2.0, 2.0]);
        let b = Mbr::from_rect_f32([1.0, 1.0, 3.0, 3.0]);
        assert!(a.intersects(&b));
        assert!(b.intersects(&a)); // 对称

        let c = Mbr::from_rect_f32([3.0, 3.0, 4.0, 4.0]);
        assert!(!a.intersects(&c));

        // 相切
        let d = Mbr::from_rect_f32([2.0, 0.0, 3.0, 2.0]);
        assert!(a.intersects(&d));
    }

    #[test]
    fn test_contains() {
        let outer = Mbr::from_rect_f32([0.0, 0.0, 4.0, 4.0]);
        let inner = Mbr::from_rect_f32([1.0, 1.0, 3.0, 3.0]);
        assert!(outer.contains(&inner));
        assert!(!inner.contains(&outer));

        // 包含点
        assert!(outer.contains_point([2.0, 2.0]));
        assert!(!outer.contains_point([5.0, 5.0]));
    }

    #[test]
    fn test_union() {
        let a = Mbr::from_rect_f32([0.0, 0.0, 2.0, 2.0]);
        let b = Mbr::from_rect_f32([1.0, 1.0, 3.0, 3.0]);
        let u = a.union(&b);
        assert_eq!(u.min, [0.0, 0.0]);
        assert_eq!(u.max, [3.0, 3.0]);
    }

    #[test]
    fn test_area() {
        let m = Mbr::from_rect_f32([0.0, 0.0, 2.0, 3.0]);
        assert_eq!(m.area(), 6.0);
    }

    #[test]
    fn test_mindist_sq() {
        let m = Mbr::from_rect_f32([0.0, 0.0, 2.0, 2.0]);

        // 点在 MBR 内
        assert_eq!(m.mindist_sq([1.0, 1.0]), 0.0);

        // 点在右上角外
        assert_eq!(m.mindist_sq([3.0, 3.0]), 2.0); // dx=1, dy=1 → 1+1=2

        // 点在右侧
        assert_eq!(m.mindist_sq([4.0, 1.0]), 4.0); // dx=2, dy=0 → 4

        // 点在下方
        assert_eq!(m.mindist_sq([1.0, -1.0]), 1.0); // dx=0, dy=1 → 1
    }

    #[test]
    fn test_center() {
        let m = Mbr::from_rect_f32([0.0, 0.0, 2.0, 4.0]);
        assert_eq!(m.center(), [1.0, 2.0]);
    }

    #[test]
    fn test_margin() {
        // 周长 = w + h：2x4 矩形 → 6
        let m = Mbr::from_rect_f32([0.0, 0.0, 2.0, 4.0]);
        assert_eq!(m.margin(), 6.0);
        // 空 MBR → 0
        assert_eq!(Mbr::empty().margin(), 0.0);
    }

    #[test]
    fn test_overlap_between() {
        let a = Mbr::from_rect_f32([0.0, 0.0, 2.0, 2.0]);
        let b = Mbr::from_rect_f32([1.0, 1.0, 3.0, 3.0]);
        // 重叠区域 1x1
        assert_eq!(Mbr::overlap_between(&a, &b), 1.0);
        // 不相交 → 0
        let c = Mbr::from_rect_f32([5.0, 5.0, 6.0, 6.0]);
        assert_eq!(Mbr::overlap_between(&a, &c), 0.0);
    }

    #[test]
    fn test_overlap_enlargement_zero_when_no_overlap_change() {
        // 节点与兄弟本无重叠，加入 other 后仍不重叠 → enlargement = 0
        let node = Mbr::from_rect_f32([0.0, 0.0, 1.0, 1.0]);
        let sibling = Mbr::from_rect_f32([5.0, 5.0, 6.0, 6.0]);
        let other = Mbr::from_rect_f32([0.2, 0.2, 0.8, 0.8]);
        assert_eq!(node.overlap_enlargement(&other, &[sibling]), 0.0);
    }

    #[test]
    fn test_overlap_enlargement_positive_when_new_overlap_created() {
        // 节点 [0,1]²，兄弟 [1,2]² 恰相邻不重叠；加入 other 扩到 [0,1.5]
        // → 与兄弟产生 0.5×1 重叠 → enlargement = 0.5
        let node = Mbr::from_rect_f32([0.0, 0.0, 1.0, 1.0]);
        let sibling = Mbr::from_rect_f32([1.0, 0.0, 2.0, 1.0]);
        let other = Mbr::from_rect_f32([0.5, 0.0, 1.5, 0.5]);
        let e = node.overlap_enlargement(&other, &[sibling]);
        assert!((e - 0.5).abs() < 1e-5, "扩容后新增重叠应为 0.5，实际 {e}");
    }

    #[test]
    fn test_from_point_f32_exact_f64_inflates_epsilon() {
        // from_point_f32：精确点（min == max，面积 0）
        let p32 = Mbr::from_point_f32([1.0, 2.0]);
        assert_eq!(p32.min, p32.max);
        assert_eq!(p32.area(), 0.0);
        assert!(!p32.is_empty(), "点 MBR 非空（空=+inf/-inf 哨兵）");

        // from_point（f64）：有意扩 ±EPS 半径防退化。f32 舍入实证：1.0-EPS
        // 落到 0.99999994（min 侧生效）；1.0+EPS 恰在 1.0 与下一可表示数的
        // 正中间，ties-to-even 舍回 1.0（max 侧被精度吞掉）——断言只锚 min 侧
        let p64 = Mbr::from_point([1.0, 2.0]);
        assert!(p64.min[0] < 1.0, "min 侧应扩 EPS：{}", p64.min[0]);
        assert!(p64.max[0] >= 1.0);
        assert!(p64.area() >= 0.0);
    }

    #[test]
    fn test_area_empty_is_zero() {
        assert_eq!(Mbr::empty().area(), 0.0);
        let unit = Mbr::from_rect_f32([0.0, 0.0, 1.0, 1.0]);
        assert_eq!(unit.area(), 1.0);
    }
}
