use pks_db::execution::Bitmap;

/// 验证不同长度 bitmap 做 AND 时，缺失行按 false 处理，避免保留越界旧命中。
#[test]
fn bitmap_and_treats_missing_rows_as_false() {
    // Arrange
    let mut left = Bitmap::new(5);
    let mut right = Bitmap::new_false(3);
    right.set(0, true);
    right.set(2, true);

    // Act
    left.and(&right);

    // Assert
    assert_eq!(left.len(), 5);
    assert_eq!(left.count(), 2);
    assert!(left.is_set(0));
    assert!(!left.is_set(1));
    assert!(left.is_set(2));
    assert!(!left.is_set(3));
    assert!(!left.is_set(4));
}

/// 验证不同长度 bitmap 做 OR 时，结果覆盖两侧全集，缺失行按 false 处理。
#[test]
fn bitmap_or_expands_to_cover_both_inputs() {
    // Arrange
    let mut left = Bitmap::new_false(2);
    left.set(1, true);
    let mut right = Bitmap::new_false(5);
    right.set(3, true);

    // Act
    left.or(&right);

    // Assert
    assert_eq!(left.len(), 5);
    assert_eq!(left.count(), 2);
    assert!(!left.is_set(0));
    assert!(left.is_set(1));
    assert!(!left.is_set(2));
    assert!(left.is_set(3));
    assert!(!left.is_set(4));
}
