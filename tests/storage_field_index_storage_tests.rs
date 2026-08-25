/// field_index 模块测试
use pks_db::storage::field_index::{Bitmap, FieldIndex};

#[test]
fn test_bitmap_basic() {
    let mut bm = Bitmap::new();
    assert!(bm.is_empty());
    bm.set(0);
    bm.set(5);
    bm.set(100);
    assert!(bm.get(0));
    assert!(!bm.get(1));
    assert!(bm.get(5));
    assert!(bm.get(100));
    assert!(!bm.get(101));
    assert_eq!(bm.count(), 3);
}

#[test]
fn test_bitmap_and() {
    let mut a = Bitmap::new();
    a.set(0);
    a.set(1);
    a.set(2);
    let mut b = Bitmap::new();
    b.set(1);
    b.set(2);
    b.set(3);
    let result = a.and(&b);
    assert!(!result.get(0));
    assert!(result.get(1));
    assert!(result.get(2));
    assert!(!result.get(3));
    assert_eq!(result.count(), 2);
}

#[test]
fn test_bitmap_or() {
    let mut a = Bitmap::new();
    a.set(0);
    a.set(1);
    let mut b = Bitmap::new();
    b.set(1);
    b.set(2);
    let result = a.or(&b);
    assert!(result.get(0));
    assert!(result.get(1));
    assert!(result.get(2));
    assert_eq!(result.count(), 3);
}

#[test]
fn test_bitmap_not() {
    let mut bm = Bitmap::new();
    bm.set(1);
    bm.set(3);
    let result = bm.not(8);
    assert!(result.get(0));
    assert!(!result.get(1));
    assert!(result.get(2));
    assert!(!result.get(3));
    assert_eq!(result.count(), 6);
}

#[test]
fn test_bitmap_iter_set() {
    let mut bm = Bitmap::new();
    bm.set(0);
    bm.set(64);
    bm.set(65);
    let positions: Vec<u32> = bm.iter_set().collect();
    assert_eq!(positions, vec![0, 64, 65]);
}

#[test]
fn test_field_index_basic() {
    let mut idx = FieldIndex::new(0);
    idx.add_record("status", "active", 0);
    idx.add_record("category", "electronics", 0);
    idx.add_record("status", "inactive", 1);
    idx.add_record("category", "books", 1);
    idx.add_record("status", "active", 2);
    idx.add_record("category", "books", 2);

    let active = idx.get_eq("status", "active").unwrap();
    assert!(active.get(0));
    assert!(!active.get(1));
    assert!(active.get(2));

    let books = idx.get_eq("category", "books").unwrap();
    assert!(!books.get(0));
    assert!(books.get(1));
    assert!(books.get(2));

    let result = active.and(books);
    assert!(!result.get(0));
    assert!(!result.get(1));
    assert!(result.get(2));
}

#[test]
fn test_field_index_ne() {
    let mut idx = FieldIndex::new(0);
    idx.add_record("status", "active", 0);
    idx.add_record("status", "inactive", 1);
    idx.add_record("status", "active", 2);

    let ne_active = idx.get_ne("status", "active", 3);
    assert!(!ne_active.get(0));
    assert!(ne_active.get(1));
    assert!(!ne_active.get(2));
}

#[test]
fn test_field_index_memory() {
    let mut idx = FieldIndex::new(0);
    for i in 0..100 {
        idx.add_record("status", if i % 2 == 0 { "active" } else { "inactive" }, i);
    }
    assert!(idx.memory_usage() <= 64);
}
