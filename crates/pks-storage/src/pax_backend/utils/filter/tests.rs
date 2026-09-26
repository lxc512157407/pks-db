use super::*;



fn make_slice() -> Vec<i64> {

    vec![-100, -1, 0, 1, 42, 42, 100, 200, i64::MAX, i64::MIN, -42, 7]

}



#[test]

fn test_eq() {

    let s = make_slice();

    let m = simd_filter_i64_slice(&s, 42, SimdCmp::Eq);

    assert_eq!(m, vec![4, 5]);

}



#[test]

fn test_ne() {

    let s = make_slice();

    let m = simd_filter_i64_slice(&s, 42, SimdCmp::Ne);

    assert_eq!(m, vec![0, 1, 2, 3, 6, 7, 8, 9, 10, 11]);

}



#[test]

fn test_gt() {

    let s = make_slice();

    let m = simd_filter_i64_slice(&s, 42, SimdCmp::Gt);

    assert_eq!(m, vec![6, 7, 8]); // 100, 200, MAX

}



#[test]

fn test_gte() {

    let s = make_slice();

    let m = simd_filter_i64_slice(&s, 42, SimdCmp::Gte);

    assert_eq!(m, vec![4, 5, 6, 7, 8]); // 42, 42, 100, 200, MAX

}



#[test]

fn test_lt() {

    let s = make_slice();

    let m = simd_filter_i64_slice(&s, 0, SimdCmp::Lt);

    assert_eq!(m, vec![0, 1, 9, 10]); // -100, -1, MIN, -42

}



#[test]

fn test_lte() {

    let s = make_slice();

    let m = simd_filter_i64_slice(&s, 0, SimdCmp::Lte);

    assert_eq!(m, vec![0, 1, 2, 9, 10]); // -100, -1, 0, MIN, -42

}



#[test]

fn test_tail_handling() {

    // 5 elements → AVX2 处理前 4，标量尾部 1

    let s = vec![1i64, 2, 3, 4, 5];

    let m = simd_filter_i64_slice(&s, 3, SimdCmp::Gte);

    assert_eq!(m, vec![2, 3, 4]);

}



#[test]

fn test_empty() {

    let s: Vec<i64> = vec![];

    let m = simd_filter_i64_slice(&s, 42, SimdCmp::Eq);

    assert!(m.is_empty());

}

