use pks_db::ffi::{pks_db_open, pks_db_close};
use std::ptr;

#[test]
fn test_simple_handle_creation() {
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        println!("Handle created: {}", handle);
        assert!(handle != 0, "Handle should be valid");
        pks_db_close(handle);
    }
}

#[test]
fn test_two_handle_creations() {
    unsafe {
        let handle1 = pks_db_open(ptr::null(), 0);
        println!("Handle 1 created: {}", handle1);
        assert!(handle1 != 0, "Handle 1 should be valid");
        pks_db_close(handle1);
        
        let handle2 = pks_db_open(ptr::null(), 0);
        println!("Handle 2 created: {}", handle2);
        assert!(handle2 != 0, "Handle 2 should be valid");
        pks_db_close(handle2);
    }
}
