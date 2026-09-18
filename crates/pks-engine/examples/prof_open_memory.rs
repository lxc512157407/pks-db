//! 一次性 profiling（§11.87）——v5：二分排除。逐层单独计时
//! Bitcask engine / PaxBackend / open_memory，定位递增来源层。

use std::time::Instant;

fn main() {
    let n: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(4);
    println!("== v5: 分层二分（{n} 轮）==");
    for i in 0..n {
        let t = Instant::now();
        let _bc = pks_bitcask::bitcask::engine::PksEngine::open_memory()
            .expect("bitcask open");
        let d_bc = t.elapsed();
        drop(_bc);

        let t = Instant::now();
        let _pax = pks_storage::pax_backend::PaxBackend::new();
        let d_pax = t.elapsed();
        drop(_pax);

        let t = Instant::now();
        let db = pks_engine::PksDb::open_memory().expect("open");
        let d_full = t.elapsed();
        drop(db);

        println!("round {i}: bitcask={d_bc:?}  pax={d_pax:?}  open_memory={d_full:?}");
    }
}
