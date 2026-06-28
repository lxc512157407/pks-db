//! HNSW 索引合并覆盖测试
//!
//! 测试 src/storage/vector/hnsw/merge.rs 的 HnswIndex::merge 方法。
//!
//! merge 逻辑分支：
//! 1. other 为空 → 提前返回（no-op）
//! 2. 维度不匹配 → 提前返回（no-op）
//! 3. 正常合并 → 逐个 insert，跳过 ID 冲突
//!
//! 交叉验证基准：merge 后 self.len() 与预期一致，self.get(id) 可取回向量。

use pks_db::storage::vector::{HnswConfig, HnswIndex};

/// 构造指定维度的 HnswConfig（其余用 Default，仅覆盖 dim 与 metric）
fn config_dim(dim: usize) -> HnswConfig {
    let mut cfg = HnswConfig::default();
    cfg.dim = dim;
    // 用小 m/ef 加速测试，不影响 merge 逻辑覆盖
    cfg.m = 4;
    cfg.m0 = 4;
    cfg.ef_construction = 16;
    cfg.ef_search = 16;
    cfg
}

// ═══════════════════════════════════════════════════════════════════════
//  提前返回分支
// ═══════════════════════════════════════════════════════════════════════

/// other 为空时 merge 是 no-op（self 不变）
#[test]
fn merge_empty_other_is_noop() {
    let mut a = HnswIndex::new(config_dim(2));
    a.insert(1, vec![1.0, 0.0]);
    let len_before = a.len();

    let empty = HnswIndex::new(config_dim(2));
    a.merge(&empty);

    assert_eq!(a.len(), len_before, "合并空索引不应改变 self 大小");
    assert_eq!(a.get(1).map(|v| v.as_slice()), Some(&[1.0, 0.0][..]));
}

/// 维度不匹配时 merge 是 no-op（self 不变）
#[test]
fn merge_dimension_mismatch_is_noop() {
    let mut a = HnswIndex::new(config_dim(2));
    a.insert(1, vec![1.0, 0.0]);
    let len_before = a.len();

    let mut b = HnswIndex::new(config_dim(4)); // 不同维度
    b.insert(10, vec![1.0, 0.0, 0.0, 0.0]);

    a.merge(&b);

    assert_eq!(
        a.len(),
        len_before,
        "维度不匹配时 self 大小不应改变"
    );
    // b 的向量不应进入 a
    assert!(a.get(10).is_none(), "维度不匹配的 other 向量不应被合并");
}

// ═══════════════════════════════════════════════════════════════════════
//  正常合并分支
// ═══════════════════════════════════════════════════════════════════════

/// 空self 合并非空 other → self 吸收 other 全部向量
#[test]
fn merge_empty_self_absorbs_all() {
    let mut a = HnswIndex::new(config_dim(2));
    let mut b = HnswIndex::new(config_dim(2));
    b.insert(10, vec![1.0, 0.0]);
    b.insert(20, vec![0.0, 1.0]);
    b.insert(30, vec![1.0, 1.0]);

    a.merge(&b);

    assert_eq!(a.len(), 3, "空 self 应吸收 other 全部 3 个向量");
    assert!(a.get(10).is_some());
    assert!(a.get(20).is_some());
    assert!(a.get(30).is_some());
}

/// 非空 self 合并非空 other（无重叠）→ 大小相加
#[test]
fn merge_disjoint_sets_adds_sizes() {
    let mut a = HnswIndex::new(config_dim(2));
    a.insert(1, vec![1.0, 0.0]);
    a.insert(2, vec![0.0, 1.0]);

    let mut b = HnswIndex::new(config_dim(2));
    b.insert(3, vec![1.0, 1.0]);
    b.insert(4, vec![2.0, 2.0]);

    a.merge(&b);

    assert_eq!(a.len(), 4, "无重叠合并后应有 4 个向量");
    for id in [1u64, 2, 3, 4] {
        assert!(a.get(id).is_some(), "id={id} 应存在");
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  ID 冲突分支（merge 的核心正确性：跳过已存在 ID）
// ═══════════════════════════════════════════════════════════════════════

/// ID 冲突时跳过（self 保留原向量，不被 other 覆盖）
#[test]
fn merge_skips_conflicting_ids_keeps_self_vector() {
    let mut a = HnswIndex::new(config_dim(2));
    a.insert(1, vec![1.0, 0.0]); // id=1

    let mut b = HnswIndex::new(config_dim(2));
    b.insert(1, vec![9.0, 9.0]); // 同 id=1，应被跳过
    b.insert(2, vec![0.0, 1.0]); // 新 id

    a.merge(&b);

    assert_eq!(a.len(), 2, "冲突 id 跳过后应有 2 个向量");
    // self 的 id=1 向量应保留原值，不被覆盖
    let v1 = a.get(1).expect("id=1 应存在");
    assert_eq!(v1.as_slice(), &[1.0, 0.0], "冲突 id 应保留 self 原向量");
    // id=2 是新的，应被插入
    assert!(a.get(2).is_some(), "非冲突 id 应被插入");
}

/// 全部 ID 冲突 → 大小不变
#[test]
fn merge_all_ids_conflict_size_unchanged() {
    let mut a = HnswIndex::new(config_dim(2));
    a.insert(1, vec![1.0, 0.0]);
    a.insert(2, vec![0.0, 1.0]);

    let mut b = HnswIndex::new(config_dim(2));
    b.insert(1, vec![9.0, 9.0]);
    b.insert(2, vec![8.0, 8.0]);

    let len_before = a.len();
    a.merge(&b);

    assert_eq!(a.len(), len_before, "全部冲突时大小不变");
    // 向量未被覆盖
    assert_eq!(a.get(1).map(|v| v.as_slice()), Some(&[1.0, 0.0][..]));
    assert_eq!(a.get(2).map(|v| v.as_slice()), Some(&[0.0, 1.0][..]));
}

/// 部分重叠合并：3+3 重叠 1 → 结果 5
#[test]
fn merge_partial_overlap() {
    let mut a = HnswIndex::new(config_dim(2));
    a.insert(1, vec![1.0, 0.0]);
    a.insert(2, vec![0.0, 1.0]);
    a.insert(3, vec![1.0, 1.0]);

    let mut b = HnswIndex::new(config_dim(2));
    b.insert(3, vec![9.0, 9.0]); // 与 a 重叠
    b.insert(4, vec![2.0, 0.0]);
    b.insert(5, vec![0.0, 2.0]);

    a.merge(&b);

    assert_eq!(a.len(), 5, "3+3 重叠 1 应得 5");
    // id=3 保留 a 的原值
    assert_eq!(
        a.get(3).map(|v| v.as_slice()),
        Some(&[1.0, 1.0][..]),
        "重叠 id 应保留 self 原向量"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  不变量验证
// ═══════════════════════════════════════════════════════════════════════

/// merge 幂等性：合并两次 other 等价于合并一次
#[test]
fn merge_idempotent_with_same_other() {
    let mut a = HnswIndex::new(config_dim(2));
    a.insert(1, vec![1.0, 0.0]);

    let b = {
        let mut tmp = HnswIndex::new(config_dim(2));
        tmp.insert(2, vec![0.0, 1.0]);
        tmp.insert(3, vec![1.0, 1.0]);
        tmp
    };

    a.merge(&b);
    let len_after_first = a.len();

    a.merge(&b); // 第二次合并同一 b（全部 id 冲突）

    assert_eq!(a.len(), len_after_first, "二次合并同一索引应幂等");
}

/// merge 后 self 可继续 insert（索引状态健康）
#[test]
fn merge_then_insert_works() {
    let mut a = HnswIndex::new(config_dim(2));
    a.insert(1, vec![1.0, 0.0]);

    let mut b = HnswIndex::new(config_dim(2));
    b.insert(2, vec![0.0, 1.0]);
    a.merge(&b);

    // merge 后继续插入新向量
    a.insert(3, vec![1.0, 1.0]);
    assert_eq!(a.len(), 3);
    assert!(a.get(3).is_some(), "merge 后插入的向量应可查询");
}

/// 两个空索引 merge 仍为空（边界）
#[test]
fn merge_two_empty_stays_empty() {
    let mut a = HnswIndex::new(config_dim(2));
    let b = HnswIndex::new(config_dim(2));
    a.merge(&b);
    assert!(a.is_empty(), "两个空索引合并应仍为空");
}
