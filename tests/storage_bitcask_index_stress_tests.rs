//! Index 并发、压力、批量操作单元测试

use std::sync::Arc;

use pks_db::storage::bitcask::index::{Index, ReplaceResult};

#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_index_concurrent_read_write() {
    let index = Arc::new(Index::new());
    let n = 2000;
    for i in 0..n {
        let key = format!("conc-{:06}", i);
        index.replace(key.as_bytes(), i as u64, |_| None);
    }
    let barrier = Arc::new(std::sync::Barrier::new(5));
    let mut handles: Vec<_> = (0..4)
        .map(|_| {
            let (idx, b) = (Arc::clone(&index), Arc::clone(&barrier));
            std::thread::spawn(move || {
                b.wait();
                for i in 0..n {
                    let _ = idx.get(format!("conc-{:06}", i).as_bytes());
                }
            })
        })
        .collect();
    {
        let (idx, b) = (Arc::clone(&index), Arc::clone(&barrier));
        handles.push(std::thread::spawn(move || {
            b.wait();
            for i in (0..n).step_by(3) {
                let key = format!("conc-{:06}", i);
                idx.replace(key.as_bytes(), i as u64 + 999999, |off| {
                    if off == i as u64 {
                        Some(key.as_bytes().to_vec())
                    } else {
                        None
                    }
                });
            }
        }));
    }
    for h in handles {
        h.join().expect("thread panicked");
    }
    for i in (0..n).step_by(3) {
        assert!(index.get(format!("conc-{:06}", i).as_bytes()).is_some());
    }
}

#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_index_many_keys_stress() {
    let index = Index::new();
    let n = 10000;
    for i in 0..n {
        let key = format!("stress-key-{:08}", i);
        assert!(matches!(
            index.replace(key.as_bytes(), i as u64, |_| None),
            ReplaceResult::Inserted
        ));
    }
    assert_eq!(index.len(), n);
    for i in 0..n {
        assert_eq!(
            index.get(format!("stress-key-{:08}", i).as_bytes()),
            Some(i as u64)
        );
    }
    for i in (0..n).step_by(2) {
        index.remove(format!("stress-key-{:08}", i).as_bytes(), |_v| true);
    }
    assert_eq!(index.len(), n / 2);
    for i in 0..n {
        let key = format!("stress-key-{:08}", i);
        if i % 2 == 0 {
            assert_eq!(index.get(key.as_bytes()), None);
        } else {
            assert_eq!(index.get(key.as_bytes()), Some(i as u64));
        }
    }
}

#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_index_replace_batch() {
    let index = Index::new();
    let items: Vec<(&[u8], u64)> = (0..50)
        .map(|i| {
            let key = format!("batch-{:04}", i);
            (
                Box::leak(key.into_bytes().into_boxed_slice()) as &[u8],
                i as u64 * 10,
            )
        })
        .collect();
    let results = index.replace_batch(&items, |_| None);
    assert_eq!(results.len(), 50);
    for (i, result) in &results {
        assert!(
            matches!(result, ReplaceResult::Inserted),
            "item {} should be Inserted",
            i
        );
    }
    for i in 0..50 {
        assert_eq!(
            index.get(format!("batch-{:04}", i).as_bytes()),
            Some(i as u64 * 10),
        );
    }
}

#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_index_batch_insert_performance_semantics() {
    let index = Index::new();
    let keys: Vec<Vec<u8>> = (0..100)
        .map(|i| format!("perf-{:04}", i).into_bytes())
        .collect();
    let items: Vec<(&[u8], u64)> = keys.iter().map(|k| (k.as_slice(), 0u64)).collect();
    let results = index.replace_batch(&items, |_| None);
    assert_eq!(results.len(), 100);
    for (_, r) in &results {
        assert!(matches!(r, ReplaceResult::Inserted));
    }
    let items2: Vec<(&[u8], u64)> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_slice(), i as u64 * 100))
        .collect();
    let _r2 = index.replace_batch(&items2, |off| {
        if off == 0 {
            Some(b"dummy".to_vec())
        } else {
            None
        }
    });
    for i in 0..100 {
        assert!(
            index.get(format!("perf-{:04}", i).as_bytes()).is_some(),
            "key perf-{:04} should exist",
            i
        );
    }
}
