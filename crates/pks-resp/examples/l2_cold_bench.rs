//! plan56 L2 冷路径微基准：进程内对比三条范围查询路径 @N 成员。
//! - tree_warm：树已建，二分（P0 稳态，参照上限）
//! - tree_rebuild：树缺失 → get_or_build 全量重建 + 二分（重启后首查现状）
//! - pax_cold：树缺失 → pax 物化表剪枝扫（L2 兜底，本 bench 的主角）
//! 输出 RESULT 行（plan56 §8 引用）。

use pks_bitcask::bitcask::engine::PksEngine;
use pks_resp::structures::StructureIo;
use std::time::Instant;

fn time_ms<F: FnMut()>(mut f: F, reps: usize) -> f64 {
    let t0 = Instant::now();
    for _ in 0..reps {
        f();
    }
    t0.elapsed().as_secs_f64() * 1000.0 / reps as f64
}

fn main() {
    for n in [10_000usize, 100_000] {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        let key = b"z";
        let t0 = Instant::now();
        for i in 0..n {
            io.zadd_mixed(key, i as f64, format!("m{i}").as_bytes()).unwrap();
        }
        let preload_ms = t0.elapsed().as_secs_f64() * 1000.0;
        // 建树（同时物化 pax 表）
        let _ = io.zset_sorted_view(key).unwrap();

        let mid = n as f64 / 2.0;
        let (lo, hi) = (mid, mid + 9.0);

        // ① 树稳态（参照上限）
        let warm = time_ms(
            || {
                let v = io.zset_range_view(key, (lo, false), (hi, false)).unwrap();
                assert_eq!(v.len(), 10);
            },
            200,
        );
        println!("RESULT l2_cold n={n} path=tree_warm ms_per_op={warm:.4} preload_ms={preload_ms:.0}");

        // ② 重建树首查（对照口径：树+pax 全失 → get_or_build 从引擎双源
        // 重建 + pax 重物化，即 P0 时代"重启后首查"的唯一形态）
        let rebuild = time_ms(
            || {
                pks_resp::structures::zset_tree_invalidate_pub(&engine, "t", key);
                let v = io.zset_range_view(key, (lo, false), (hi, false)).unwrap();
                assert_eq!(v.len(), 10);
            },
            20,
        );
        println!("RESULT l2_cold n={n} path=tree_rebuild_full ms_per_op={rebuild:.4}");

        // ③ pax 冷路径（树失 pax 在）——lib 的 doc-hidden 探针只丢树保 pax
        let pax = time_ms(
            || {
                pks_resp::structures::zset_tree_drop_keep_pax_pub(&engine, "t", key);
                let v = io.zset_range_view(key, (lo, false), (hi, false)).unwrap();
                assert_eq!(v.len(), 10);
            },
            20,
        );
        println!("RESULT l2_cold n={n} path=pax_cold_pruned ms_per_op={pax:.4}");

        // ④ pax 冷路径稳态（连续查询不再重建——树缺失期间反复 pax 扫）
        let pax_steady = time_ms(
            || {
                let v = io.zset_range_view(key, (lo, false), (hi, false)).unwrap();
                assert_eq!(v.len(), 10);
            },
            200,
        );
        println!("RESULT l2_cold n={n} path=pax_cold_steady ms_per_op={pax_steady:.4}");
    }
}
