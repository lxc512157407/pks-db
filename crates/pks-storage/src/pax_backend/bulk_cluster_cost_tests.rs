//! plan33 遗留项实测：**`bulk_insert_columnar`（≥8192 行直写列存）路径的聚类排序代价**。
//!
//! ## 为什么现在才测这个
//!
//! `docs/plans/plan33-rotation-clustering.md` 实测段已经量化过 bitcask→rotate 路径
//! 的聚类排序代价（10 万行 force 旋转 plain 51.7ms → clustered 57.4ms，**+10.9%**，
//! 低于 15% 吞吐门）。但它自己留了一句承认：
//!
//! > 「首批 ≥8192 行走 `bulk_insert_columnar` 直写列存**绕过旋转**，吞吐门用 8000/批
//! >   才真正测到排序路径」
//!
//! 也就是说：**这条路径从来没被排序代价测量覆盖过**。而它的性质比 rotate 路径更敏感——
//! rotate 由后台 TTL 扫描触发（用户 INSERT 早已返回），而 `bulk_insert_columnar` 是
//! **同步**内联在 `insert_many_binary__shell` 里的（`backend_impl/write.rs:221`），
//! 任何加在它上面的 CPU 成本都**直接变成用户写延迟**。
//!
//! ## 本实验回答
//!
//! 给 bulk 路径补上聚类排序，要付多少 CPU —— 以及这笔钱买回多少剪枝。
//! （读侧收益口径与 `zone_map_pruning_tests::sorted_run_pruning_bench` 完全一致。）
//!
//! ## 键类型约束（plan33 v1）
//!
//! `cluster_key_supported` 只受理数值/日期族，**拒绝 Str**；且聚类键列前不得有 Str 列。
//! 故本实验聚类键用 `ts: I64`（PKS-DB 默认 10 万行以内最典型的范围查询维度），
//! 而非上一轮实验里的 `biz_key: String`——后者 plan33 实际会拒绝。

mod bulk_cluster_cost_tests {
    use crate::pax_backend::rotation_cluster::SortKey;
    use crate::pax_backend::utils::zone_map_reset;
    use crate::pax_backend::utils::zone_map_snapshot;
    use crate::pax_backend::PaxBlock;
    use crate::pax_backend::PaxTable;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    use pks_common::value::CompactValue;
    use rayon::prelude::*;
    use std::collections::HashMap;
    use std::time::Instant;

    const N: usize = 65_536;
    /// 与 `adaptive_block_size(65536)` 对齐（10_000..=99_999 → 4096）
    const BS: usize = 4096;
    const ITERS: usize = 9;

    // 查询窗口：[1000, 1255] —— 256 行，占全量 0.39%
    const Q_LO: i64 = 1000;
    const Q_HI: i64 = 1255;
    const EXPECTED: usize = 1255 - 1000 + 1;

    fn names() -> Vec<String> {
        vec!["seq".into(), "ts".into(), "payload".into()]
    }
    fn types() -> Vec<FieldType> {
        vec![FieldType::I64, FieldType::I64, FieldType::I64]
    }

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "bench_events".into(),
            fields: vec![
                FieldDef {
                    name: "seq".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "ts".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "payload".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// N 行：`seq` 单调递增（到达序），`ts` 是 `0..N` 的一个**排列**（业务时间乱序
    /// 到达——OLTP 常态）。用排列而非取模随机：后者有值碰撞（实测窗口内只有 244/256
    /// 行），令窗口行数不可判定；排列保证每个 ts 值恰好一行。
    /// 确定性 Fisher-Yates（xorshift 驱动），保证可复现。
    fn gen_rows() -> Vec<(i64, Vec<CompactValue>)> {
        let mut s: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut ts_perm: Vec<i64> = (0..N as i64).collect();
        for i in (1..N).rev() {
            let j = (rnd() as usize) % (i + 1);
            ts_perm.swap(i, j);
        }
        ts_perm
            .into_iter()
            .enumerate()
            .map(|(i, ts)| {
                (
                    i as i64,
                    vec![
                        CompactValue::I64(i as i64),
                        CompactValue::I64(ts),
                        CompactValue::I64(ts.wrapping_mul(3)),
                    ],
                )
            })
            .collect()
    }

    /// 现状 bulk 路径的忠实复刻：
    /// `rows.par_chunks(adaptive_bs).map(|chunk| build_block_generic(chunk, ...))`
    fn build_all<C: AsRef<[CompactValue]> + Sync>(rows: &[(i64, C)]) -> Vec<PaxBlock> {
        let (n, t) = (names(), types());
        rows.par_chunks(BS)
            .map(|c| PaxTable::build_block_generic(c, &n, &t))
            .collect()
    }

    /// 变体：`sort_unstable_by_key`（pattern-defeating quicksort）。
    fn sort_indexed_unstable(rows: &[(i64, Vec<CompactValue>)]) -> Vec<(i64, &[CompactValue])> {
        let mut keyed: Vec<(SortKey, u32)> = Vec::with_capacity(rows.len());
        for (i, (_, v)) in rows.iter().enumerate() {
            let k = match &v[1] {
                CompactValue::I64(x) => SortKey::from_i64(*x),
                _ => SortKey::null_last(),
            };
            keyed.push((k, i as u32));
        }
        keyed.sort_unstable_by_key(|a| a.0);
        keyed
            .into_iter()
            .map(|(_, i)| (rows[i as usize].0, rows[i as usize].1.as_slice()))
            .collect()
    }

    /// ★ 块间分区（block-interval partition）：**不做全排序**。
    ///
    /// 关键观察：zone_map 只用 min/max ⇒ 剪枝只要求**块间值域互不重叠**，
    /// **块内是否有序对剪枝完全无影响**。故无需 O(N log N) 全排序，只需把
    /// keyed 切成分位点分割的 K 段（段间有序、段内任意）。
    ///
    /// 手法：`select_nth_unstable_by_key` 递归二分 ⇒ **O(N log K)**，K=块数。
    /// 本例 K=16 ⇒ 4 趟线性扫描，理论约为全排序（log₂N=16 趟）的 1/4。
    fn block_partition(rows: &[(i64, Vec<CompactValue>)]) -> Vec<(i64, &[CompactValue])> {
        let mut keyed: Vec<(SortKey, u32)> = Vec::with_capacity(rows.len());
        for (i, (_, v)) in rows.iter().enumerate() {
            let k = match &v[1] {
                CompactValue::I64(x) => SortKey::from_i64(*x),
                _ => SortKey::null_last(),
            };
            keyed.push((k, i as u32));
        }
        let nblocks = N / BS;
        partition_rec(&mut keyed, nblocks);
        keyed
            .into_iter()
            .map(|(_, i)| (rows[i as usize].0, rows[i as usize].1.as_slice()))
            .collect()
    }

    /// 递归二分：把 slice 按 blocks 份的分位点切开（段间严格有序，段内不排）。
    fn partition_rec(slice: &mut [(SortKey, u32)], blocks: usize) {
        if blocks <= 1 || slice.len() <= 1 {
            return;
        }
        let half = blocks / 2;
        let split = slice.len() * half / blocks;
        let (left, _, right) = slice.select_nth_unstable_by_key(split, |a| a.0);
        partition_rec(left, half);
        partition_rec(right, blocks - half);
    }

    /// 索引化排序（plan33 同手法，绝不搬运 payload）：
    /// 提键到 `(SortKey, idx)` 小数组 → `sort_by_key`（稳定，等价键保到达序）→ 零拷贝 permute。
    fn sort_indexed(rows: &[(i64, Vec<CompactValue>)]) -> Vec<(i64, &[CompactValue])> {
        let mut keyed: Vec<(SortKey, u32)> = Vec::with_capacity(rows.len());
        for (i, (_, v)) in rows.iter().enumerate() {
            let k = match &v[1] {
                CompactValue::I64(x) => SortKey::from_i64(*x),
                _ => SortKey::null_last(),
            };
            keyed.push((k, i as u32));
        }
        keyed.sort_by_key(|a| a.0);
        keyed
            .into_iter()
            .map(|(_, i)| (rows[i as usize].0, rows[i as usize].1.as_slice()))
            .collect()
    }

    /// 取多次运行的中位数（去首次冷启动与调度抖动）
    fn median_ns(mut f: impl FnMut() -> u64) -> u64 {
        let mut v = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            v.push(f());
        }
        v.sort_unstable();
        v[ITERS / 2]
    }

    /// ★ 块内行定位成本（逻辑行访问次数）。
    ///
    /// `sorted=true` ⇒ 块内单调，可用**二分**定位窗口的首尾，只触碰落在窗口内的行；
    /// `sorted=false` ⇒ 块内无序，只能**线性全扫**整块。
    ///
    /// 这是 zone_map 跳块之后的**第二层**：跳块决定访问哪几个块，块内有序决定
    /// 每个幸存块里要碰多少行。前者已被现有 `scan_columns_pruned` 兑现，
    /// 后者在 **PAX 侧尚未实现**（`pks-storage` 内 `partition_point`/`binary_search`
    /// 零命中，scan 粒度恒为整块）。
    ///
    /// 但也不必从零设计：**L0 bitcask 层的 `SortedFieldIndex` 早已实现同套思路**
    /// （`ZoneMap 裁剪 + partition_point 二分`，见 `pks-bitcask/.../sorted_index.rs`），
    /// 可直接照抄。
    fn intra_block_accesses(block: &PaxBlock, ci: usize, lo: i64, hi: i64, sorted: bool) -> usize {
        let n = block.row_count;
        if n == 0 {
            return 0;
        }
        let val = |r: usize| -> i64 {
            match block.columns[ci].get(r) {
                Some(pks_common::column_value::ColumnValue::I64(v)) => v,
                _ => i64::MAX,
            }
        };
        let log2ceil = usize::BITS as usize - (n as usize).leading_zeros() as usize;

        if !sorted {
            return n; // 线性全扫
        }
        // 二分：第一个 >= lo
        let (mut l, mut r) = (0usize, n);
        while l < r {
            let m = (l + r) / 2;
            if val(m) < lo {
                l = m + 1;
            } else {
                r = m;
            }
        }
        let start = l;
        if start >= n {
            return log2ceil; // 全在窗口右侧：只有二分开销
        }
        // 二分：第一个 > hi
        let (mut l2, mut r2) = (start, n);
        while l2 < r2 {
            let m = (l2 + r2) / 2;
            if val(m) <= hi {
                l2 = m + 1;
            } else {
                r2 = m;
            }
        }
        let end = l2;
        2 * log2ceil + (end - start)
    }

    /// 统计一种布局在给定窗口下的**总逻辑行访问量** = Σ(幸存块内的行访问)。
    fn total_row_accesses(blocks: &[PaxBlock], col: &str, lo: i64, hi: i64, sorted: bool) -> usize {
        let entity = entity();
        let table_fields = PaxTable::new(&entity);
        let ci = table_fields.field_index.get(col).copied().unwrap();
        let hint = RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(lo))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(hi))),
        };
        let mut total = 0;
        for block in blocks {
            let pruned = block
                .columns
                .get(ci)
                .and_then(|c| c.zone_map.as_ref())
                .is_some_and(|zm| !crate::pax_backend::utils::zone_overlaps_hint(zm, &hint));
            if !pruned {
                total += intra_block_accesses(block, ci, lo, hi, sorted);
            }
        }
        total
    }

    /// 把 blocks 装进 PaxTable 做范围查询，返回（窗口内行数, chunk 数, 耗时 ns, checked, skipped）
    fn range_query(blocks: Vec<PaxBlock>) -> (usize, usize, u64, u64, u64) {
        range_query_on(blocks, "ts", Q_LO, Q_HI)
    }

    /// 指定列的范围查询——用于对比「需排的列」与「天然有序的主键列」。
    fn range_query_on(
        blocks: Vec<PaxBlock>,
        col: &str,
        lo: i64,
        hi: i64,
    ) -> (usize, usize, u64, u64, u64) {
        let mut table = PaxTable::new(&entity());
        table.blocks = blocks;
        table.total_rows = N;

        let h = RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(lo))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(hi))),
        };
        let mut hints = HashMap::new();
        hints.insert(col.to_string(), h);
        let fields = vec![col.to_string(), "payload".to_string()];

        zone_map_reset();
        let start = Instant::now();
        let chunks = table.scan_columns_pruned(&fields, &Default::default(), &hints);
        let ns = start.elapsed().as_nanos() as u64;
        let (checked, skipped) = zone_map_snapshot();

        // 值级精确计数（scan 只跳块、不过滤，故必须落到值级才算查询结果）
        let ci = table.field_index.get(col).copied().unwrap();
        let mut hit = 0;
        for block in &table.blocks {
            for r in 0..block.row_count {
                if let Some(pks_common::column_value::ColumnValue::I64(v)) =
                    block.columns[ci].get(r)
                    && (lo..=hi).contains(&v)
                {
                    hit += 1;
                }
            }
        }
        (hit, chunks.len(), ns, checked, skipped)
    }

    #[test]
    fn bulk_path_cluster_sort_cost_and_pruning_payoff() {
        let rows = gen_rows();

        // ── A 现状：bulk 路径不排序 ──
        let a_ns = median_ns(|| {
            let start = Instant::now();
            let _ = build_all(&rows);
            start.elapsed().as_nanos() as u64
        });

        // ── B 补上聚类排序后在同一 build 路径 ──
        let b_ns = median_ns(|| {
            let start = Instant::now();
            let permuted = sort_indexed(&rows);
            let _ = build_all(&permuted);
            start.elapsed().as_nanos() as u64
        });

        // ── 纯排序（提键+permute，不含 build）──
        let s_ns = median_ns(|| {
            let start = Instant::now();
            let _ = sort_indexed(&rows);
            start.elapsed().as_nanos() as u64
        });

        // ── 变体：unstable 排序（不含 build）──
        let u_ns = median_ns(|| {
            let start = Instant::now();
            let _ = sort_indexed_unstable(&rows);
            start.elapsed().as_nanos() as u64
        });

        // ── ★ 变体：块间分区（不做全排序，不含 build）──
        let p_ns = median_ns(|| {
            let start = Instant::now();
            let _ = block_partition(&rows);
            start.elapsed().as_nanos() as u64
        });

        // ── 纯 build 基线（排除排序，单独量 logical build 的地板）──
        let perm_for_build = sort_indexed(&rows);
        let build_ns = median_ns(|| {
            let start = Instant::now();
            let _ = build_all(&perm_for_build);
            start.elapsed().as_nanos() as u64
        });

        // ── 剪枝收益（同一份数据，唯一变量是「有没有先排序」）──
        let (a_hit, a_chunks, a_q_ns, a_checked, a_skipped) = range_query(build_all(&rows));
        let permuted = sort_indexed(&rows);
        let (b_hit, b_chunks, b_q_ns, b_checked, b_skipped) = range_query(build_all(&permuted));

        // ── C：完全不排序的现状布局，但查询走**主键 seq**（代价 0）──
        // seq 是自增到达序 ⇒ 现状布局天然按 seq 单调 ⇒ zone_map 应已可剪枝。
        // 这是「键已存在最优」的验证：若成立，则主键范围查询无需付任何排序成本。
        let (c_hit, c_chunks, c_q_ns, c_checked, c_skipped) =
            range_query_on(build_all(&rows), "seq", Q_LO, Q_HI);

        // ── D：块间分区（不全排序）后的布局，查 ts ──
        // 预期：剪枝率与全排序等价（zone_map 只看 min/max），但成本高一个档次地低。
        let partitioned = block_partition(&rows);
        let (d_hit, d_chunks, d_q_ns, d_checked, d_skipped) =
            range_query(build_all(&partitioned));

        let rate = |x: u64, y: u64| {
            if x + y == 0 {
                0.0
            } else {
                (y as f64 / (x + y) as f64) * 100.0
            }
        };
        let a_rate = rate(a_checked, a_skipped);
        let b_rate = rate(b_checked, b_skipped);
        let c_rate = rate(c_checked, c_skipped);
        let d_rate = rate(d_checked, d_skipped);

        // ── E：第二层成本——幸存块内的行访问量（用户的「块内二分」洞察）──
        // B 全排序：块内也单调 ⇒ 可二分；D 块间分区：块内无序 ⇒ 只能线性全扫。
        let b_blocks = build_all(&permuted);
        let d_blocks = build_all(&partitioned);
        let e_b_accesses = total_row_accesses(&b_blocks, "ts", Q_LO, Q_HI, true);
        let e_d_accesses = total_row_accesses(&d_blocks, "ts", Q_LO, Q_HI, false);
        let e_a_accesses = total_row_accesses(&build_all(&rows), "ts", Q_LO, Q_HI, false);

        let overhead_pct = (b_ns as f64 / a_ns as f64 - 1.0) * 100.0;
        let per_row_ns = b_ns as f64 / N as f64;
        let sort_per_row_ns = s_ns as f64 / N as f64;

        // ── 项目已公开基线（`docs/guides/performance.md` / `docs/README.md` / plan33）──
        // 校准意义：同一个绝对成本（如 50ns/行）加在慢基线上只有几个百分点，
        // 加在快基线上可以是数倍。**百分比门槛只在同基线内可比**，故必须摆绝对量。
        let baselines: &[(&str, f64)] = &[
            ("insert_many_typed 列写 3列（当前最快路径）", 5.6),
            ("insert_many_binary 行写", 12.2),
            ("insert_many_typed 列写 25列", 47.6),
            ("批量端到端 batch=1000（含 DSQP 解析校验）", 64.0),
            ("单条 INSERT 端到端", 500.0),
            ("rotate force 旋转（plan33 实测 51.7ms/10万）", 517.0),
        ];

        // ── 报告（libtest 吞 println!，故同时支持写文件）──
        let mut r = String::new();
        let line = |r: &mut String, s: &str| {
            r.push_str(s);
            r.push('\n');
        };
        line(&mut r, "# bulk ≥8192 直写列存路径：聚类排序的代价与买回的剪枝");
        line(&mut r, "");
        line(
            &mut r,
            &format!("数据：{} 行 × 3 列（seq/ts/payload 全 I64），分块 {} 行/块 = {} 块；ITERS={}（取中位数）", N, BS, N / BS, ITERS),
        );
        line(&mut r, "");
        line(&mut r, "## 写侧代价（毫秒）");
        line(&mut r, "");
        line(&mut r, "| 口径 | 耗时 ms | 相对现状 | per-row ns |");
        line(&mut r, "|---|---|---|---|");
        line(
            &mut r,
            &format!(
                "| A 现状（不排序） | {:.2} | — | {:.1} |",
                a_ns as f64 / 1e6,
                a_ns as f64 / N as f64
            ),
        );
        line(
            &mut r,
            &format!(
                "| B 补聚类排序 | {:.2} | {:+.1}% | {:.1} |",
                b_ns as f64 / 1e6,
                overhead_pct,
                per_row_ns
            ),
        );
        line(
            &mut r,
            &format!(
                "| └ 其中纯排序 | {:.2} | 占 B 的 {:.1}% | {:.1} |",
                s_ns as f64 / 1e6,
                (s_ns as f64 / b_ns as f64) * 100.0,
                sort_per_row_ns
            ),
        );
        line(&mut r, "");
        line(&mut r, "## 「换个位置排，能便宜吗」——排序策略 vs 位置");
        line(&mut r, "");
        line(
            &mut r,
            "| 策略 | ns/行 | 相对 sort_by_key |",
        );
        line(&mut r, "|---|---|---|");
        line(
            &mut r,
            &format!(
                "| sort_by_key（稳定，plan33 现手法） | {:.1} | — |",
                s_ns as f64 / N as f64
            ),
        );
        line(
            &mut r,
            &format!(
                "| sort_unstable_by_key（PDQ） | {:.1} | {:+.1}% |",
                u_ns as f64 / N as f64,
                (u_ns as f64 / s_ns as f64 - 1.0) * 100.0
            ),
        );
        line(
            &mut r,
            &format!(
                "| **块间分区 select_nth（O(N log K)，不全排）** | **{:.1}** | **{:+.1}%** |",
                p_ns as f64 / N as f64,
                (p_ns as f64 / s_ns as f64 - 1.0) * 100.0
            ),
        );
        line(
            &mut r,
            &format!(
                "| 纯 build_block_generic（地板，不含排序） | {:.1} | — |",
                build_ns as f64 / N as f64
            ),
        );
        line(&mut r, "");
        line(
            &mut r,
            "> 成本结构：排序是不可避免的 O(N log N)，**与插在列组装点还是 par_chunks 前无关**——",
        );
        line(
            &mut r,
            "> 换位置只能省掉搬运，而索引化排序早已做到零拷贝 permute，搬运成本接近 0。",
        );
        line(&mut r, "");
        line(&mut r, "");
        line(
            &mut r,
            &format!("本次实测的**纯排序绝对成本 = {:.1} ns/行**。把它分别摞到项目各条已公开基线上：", sort_per_row_ns),
        );
        line(&mut r, "");
        line(&mut r, "| 已知基线 | 基线 ns/行 | 摞上排序后 | 相对增幅 |");
        line(&mut r, "|---|---|---|---|");
        for (name, base) in baselines {
            line(
                &mut r,
                &format!(
                    "| {} | {:.1} | {:.1} | **{:+.0}%** |",
                    name,
                    base,
                    base + sort_per_row_ns,
                    (sort_per_row_ns / base) * 100.0
                ),
            );
        }
        line(&mut r, "");
        line(
            &mut r,
            "> 读法：plan33 的「+10.9%」是按 rotate 基线（517ns/行）算的。同一个绝对成本摞到",
        );
        line(
            &mut r,
            "> 快路径（5.6ns/行）上会是天壤之别。**百分比不可跨基线比较，只有 ns/行 可。",
        );
        line(&mut r, "");
        line(&mut r, "## 读侧买回的收益（查询窗口 [1000,1255]，256 行 / 0.39%）");
        line(&mut r, "");
        line(&mut r, "| 分布 | checked | skipped | 剪枝率 | chunk 数 | 窗口内行数 | 查询 ns |");
        line(&mut r, "|---|---|---|---|---|---|---|");
        line(
            &mut r,
            &format!(
                "| A 现状（乱序） | {} | {} | {:.1}% | {} | {} | {} |",
                a_checked, a_skipped, a_rate, a_chunks, a_hit, a_q_ns
            ),
        );
        line(
            &mut r,
            &format!(
                "| B 排序后（查 ts） | {} | {} | {:.1}% | {} | {} | {} |",
                b_checked, b_skipped, b_rate, b_chunks, b_hit, b_q_ns
            ),
        );
        line(
            &mut r,
            &format!(
                "| **C 零排序·查主键 seq** | {} | {} | **{:.1}%** | {} | {} | {} |",
                c_checked, c_skipped, c_rate, c_chunks, c_hit, c_q_ns
            ),
        );
        line(
            &mut r,
            &format!(
                "| **D 块间分区·查 ts** | {} | {} | **{:.1}%** | {} | {} | {} |",
                d_checked, d_skipped, d_rate, d_chunks, d_hit, d_q_ns
            ),
        );
        line(&mut r, "");
        line(&mut r, "## ★ 第二层：幸存块内的行访问量（块能否二分）");
        line(&mut r, "");
        line(
            &mut r,
            "跳块只决定**访问哪几个块**；块内是否有序决定**每个幸存块里要碰多少行**。前者已由",
        );
        line(
            &mut r,
            "`scan_columns_pruned` 兑现；PAX 侧**后者尚未实现**（本 crate 内无二分，",
        );
        line(
            &mut r,
            "scan 粒度恒为整块）。但不必从零设计——L0 bitcask 的 `SortedFieldIndex` 已实现",
        );
        line(
            &mut r,
            "同套「ZoneMap 裁剪 + `partition_point` 二分」，可直接照抄。",
        );
        line(&mut r, "");
        line(&mut r, "| 布局 | 块内有序 | 定位方式 | 逻辑行访问次数 | 相对全排序 |");
        line(&mut r, "|---|---|---|---|---|");
        line(
            &mut r,
            &format!(
                "| B 全排序 | 是 | **二分 O(log n)** | **{}** | — |",
                e_b_accesses
            ),
        );
        line(
            &mut r,
            &format!(
                "| D 块间分区 | 否 | 线性全扫 O(n) | {} | {:.1}× 全排序 |",
                e_d_accesses,
                e_d_accesses as f64 / e_b_accesses.max(1) as f64
            ),
        );
        line(
            &mut r,
            &format!(
                "| A 现状（乱序） | 否 | 线性全扫（且不跳块） | {} | {:.1}× 全排序 |",
                e_a_accesses,
                e_a_accesses as f64 / e_b_accesses.max(1) as f64
            ),
        );
        line(&mut r, "");
        if let Ok(p) = std::env::var("PKS_BULK_CLUSTER_BENCH_REPORT") {
            let _ = std::fs::write(&p, &r);
        }
        println!("{}", r);

        // ══ 断言 1：语义不变（物理布局优化不得改变结果集）══
        assert_eq!(
            a_hit, EXPECTED,
            "乱序分布窗口内应恰好 {} 行，实测 {}",
            EXPECTED, a_hit
        );
        assert_eq!(
            b_hit, EXPECTED,
            "★ 聚类排序改变了查询结果：必须是纯物理优化，实测 {} != {}",
            b_hit, EXPECTED
        );

        // ══ 断言 2：排序确实生效（sanity，否则后面全是空谈）══
        let sorted_permuted = sort_indexed(&rows);
        let monotone = sorted_permuted.windows(2).all(|w| {
            let a = match &w[0].1[1] {
                CompactValue::I64(x) => *x,
                _ => i64::MAX,
            };
            let b = match &w[1].1[1] {
                CompactValue::I64(x) => *x,
                _ => i64::MAX,
            };
            a <= b
        });
        assert!(monotone, "sort_indexed 后 ts 必须全局单调不减");

        // ══ 断言 3：读侧收益真实存在 ══
        assert!(
            b_skipped > 0 && b_rate > 40.0,
            "排序后应显著剪枝，实测跳过 {}/{} 块（{:.1}%）",
            b_skipped,
            b_checked + b_skipped,
            b_rate
        );
        assert!(
            a_skipped == 0,
            "乱序下每块 ts 区间覆盖全域，应零剪枝，实测跳过 {} 块",
            a_skipped
        );

        // ══ 断言 3b：主键范围查询零排序即可剪枝（「键已存在最优」的证伪/证实）══
        // seq 是自增到达序 ⇒ 现状（完全不排序）布局已按 seq 单调 ⇒ zone_map 天然可剪。
        // 这条成立意味着：**主键范围查询不需要付任何排序成本**。
        assert_eq!(
            c_hit, EXPECTED,
            "主键范围查询窗口内应恰好 {} 行，实测 {}",
            EXPECTED, c_hit
        );
        assert!(
            c_rate > 40.0 && c_chunks < a_chunks,
            "★「键已存在最优」失效：零排序的主键范围查询应已能剪枝，实测跳过 {}/{} 块（{:.1}%）、chunk {} vs 全扫 {}",
            c_skipped, c_checked + c_skipped, c_rate, c_chunks, a_chunks
        );

        // ══ 断言 3c：块间分区应与全排序给出同等的剪枝收益，但显著更便宜 ══
        // 依据：zone_map 只依赖 min/max，剪枝能力由「块间值域是否重叠」决定，
        //       与块内次序无关。故 D 的剪枝率必须与 B 相当。
        assert_eq!(d_hit, EXPECTED, "块间分区不得改变查询结果");
        assert!(
            d_rate >= b_rate - 5.0,
            "块间分区应与全排序剪枝收益相当，实测 D={:.1}% B={:.1}%",
            d_rate, b_rate
        );
        assert!(
            p_ns < s_ns,
            "块间分区（O(N log K)）应快于全排序（O(N log N)），实测 {}ns vs {}ns",
            p_ns, s_ns
        );

        // ══ 断言 3d：块内有序的「二分红利」必须真实存在 ══
        // 用户的洞察：块内有序可二分定位，不必线性全扫。此处量化其量级。
        assert!(
            e_b_accesses < e_d_accesses,
            "★ 块内可二分应显著少于线性全扫：B={} D={}",
            e_b_accesses,
            e_d_accesses
        );

        // ══ 断言 4：本路径的工程含义 ══
        // 注意：**不在这里套用 plan33 的 15% 门槛**。那条门槛是按 rotate 基线
        // （517ns/行）算的；本路径（bulk 直写列存）的基线快一个数量级以上，同一个
        // 绝对成本在这里的相对增幅不可同日而语。此处只对绝对成本做数量级守卫，
        // 防止将来排序实现退化；「是否可接受」是产品决策，留给报告里的对照表。
        assert!(
            sort_per_row_ns > 0.0,
            "纯排序成本必须可测且非零（实测 {:.2} ns/行）",
            sort_per_row_ns
        );
        assert!(
            sort_per_row_ns < 1000.0,
            "纯排序 absolute 成本数量级守卫：{:.1} ns/行 已超单条 INSERT 端到端预算",
            sort_per_row_ns
        );
    }
}
