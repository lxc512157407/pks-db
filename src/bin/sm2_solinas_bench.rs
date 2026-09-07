use pks_db::crypto::big_int::{U256, U512};
use pks_db::crypto::field::sm2_fast_reduce;
use std::time::Instant;

fn main() {
    let lo = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    );
    let hi = U256::new(
        0x123456789ABCDEF0,
        0x0FEDCBA987654321,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
    );
    let all_f = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
    );

    let inputs: Vec<U512> = vec![
        U512::from_u256(hi, lo),
        U512::from_u256(all_f, all_f),
        U512::from_u256(U256::ZERO, lo),
    ];

    let iterations = 100_000;
    for input in &inputs {
        let start = Instant::now();
        for _ in 0..iterations {
            let _ = sm2_fast_reduce(input);
        }
        let elapsed = start.elapsed();
        println!(
            "sm2_fast_reduce hi={:x?} lo={:x?}: {} iterations in {:.2}ms ({:.2} ns/iter)",
            input.words.get(4..8).unwrap_or(&input.words),
            input.words.get(0..4).unwrap_or(&input.words),
            iterations,
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_nanos() as f64 / iterations as f64
        );
    }
}
