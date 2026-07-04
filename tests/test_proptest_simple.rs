use proptest::prelude::*;

proptest! {
    #[test]
    fn test_simple(x in 0u32..100) {
        prop_assert!(x < 100);
    }
}
