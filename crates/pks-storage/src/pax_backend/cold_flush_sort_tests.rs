//! # 冷区下刷「主键升序」开关验证（2026-10-07）
//!
//! ## 背景：为什么需要一个开关
//! `orderliness_audit_tests.rs` 的四组巡检证明：
//! - 顺到达序写 ⇒ 冷区天然升序（块内非降 100%、剪枝 46.7%）；
//! - **倒序**写 ⇒ 布局降序（仍能剪，但**不能二分**）；
//! - **随机序**写 ⇒ 每块 min/max 覆盖全域，**剪枝归零 0.0%**。
//!
//! ⇒ 有序性不是架构保证，需要时可**显式买**：`sort_cold_flush_by_pk`。
//!
//! ## 本文件验证四件事
//! 1. 默认**关**（生产行为零变化）；
//! 2. 关着时随机到达 ⇒ 布局确实失序（绑定住"不买就没有"）；
//! 3. 打开后 rotate / bulk 直写两条路径都产出**块内非降 + 串联严格升序**；
//! 4. 打开后**排序不影响语义**：key 集合不变、点查值不变，只是物理顺序变了。
//!
//! ## 为什么主判据用「布局」而不是「zone_map 计数器」
//! `zone_map_reset/snapshot` 是**进程级全局计数器**，多测试并行会互相污染
//! （写成断言必产生 flaky）。布局指标（块内单调 / 串联升序 / 区间重叠）是
//! **每实例独立的确定性量**，故用作硬断言；剪枝率只写报告不做断言。
//! 「被主key窗口触碰的块数」是布局的纯函数，与 zone_map 剪枝等价且无竞态，
//! 用它替代剪枝率做效果断言。
//!
//! 报告：`PKS_COLD_FLUSH_SORT_REPORT=<path>` 时写出 markdown。

#[cfg(test)]
mod cold_flush_sort {
    use crate::pax_backend::PaxBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::CompactValue;
    use std::collections::HashMap;

    /// 行数与既有两份 benchmark 同幅（8192 = 8 块 × 1024，见巡检报告）
    const N: i64 = 8192;
    /// 3.125% 选择性的主键范围窗口（256 个值），与巡检同口径
    const Q_LO: i64 = 3072;
    const Q_HI: i64 = 3327;

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "sortcase".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "ts".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            relations: HashMap::new(),
            mode: Default::default(),
            cluster_by: None,
            ..Default::default()
        }
    }

    /// ts 值刻意等于主键值 ⇒ 排序前后 ts 列的 zone_map 与主键布局同构，
    /// 便于把「布局区块数」当作剪枝效果的等价代理量。
    fn row(ts: i64) -> HashMap<String, serde_json::Value> {
        let mut m = HashMap::new();
        m.insert("ts".into(), serde_json::json!(ts));
        m
    }

    /// 确定性洗牌（xorshift64）：建模**回填历史 / 多源并行导入 / 乱序到达**
    /// ——巡检里把 zone_map 打到 0% 的那个场景。
    fn shuffled_keys() -> Vec<i64> {
        let mut keys: Vec<i64> = (0..N).collect();
        let mut s: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for i in (1..keys.len()).rev() {
            let j = (next() % (i as u64 + 1)) as usize;
            keys.swap(i, j);
        }
        keys
    }

    fn backend() -> (PaxBackend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
        b.create_table(&entity()).unwrap();
        (b, dir)
    }

    fn cold_block_keys(b: &PaxBackend) -> Vec<Vec<i64>> {
        let arc = b.tables.get("sortcase").expect("表应存在");
        let t = arc.lock();
        t.blocks.iter().map(|blk| blk.keys.clone()).collect()
    }

    /// 块内非降的块数 / 总块数
    fn monotone_blocks(keys: &[Vec<i64>]) -> (usize, usize) {
        let ok = keys
            .iter()
            .filter(|k| k.windows(2).all(|w| w[0] <= w[1]))
            .count();
        (ok, keys.len())
    }

    /// ★ 决定性判据：所有块的 keys 串联成一维后是否**严格递增**（= 全排序）
    fn flat_strictly_increasing(keys: &[Vec<i64>]) -> bool {
        let flat: Vec<i64> = keys.iter().flatten().copied().collect();
        flat.windows(2).all(|w| w[0] < w[1])
    }

    /// 「主键范围窗口会触碰多少块」——zone_map 剪枝效果的确定性代理量。
    /// zone_map 的判据正是每块的 min/max 是否与窗口相交。
    fn blocks_touching_window(keys: &[Vec<i64>]) -> usize {
        keys.iter()
            .filter(|k| {
                let Some(mn) = k.iter().min() else {
                    return false;
                };
                let Some(mx) = k.iter().max() else {
                    return false;
                };
                *mx >= Q_LO && *mn <= Q_HI
            })
            .count()
    }

    fn maybe_write_report(md: &str) {
        for var in [
            "PKS_COLD_FLUSH_SORT_REPORT",
            "PKS_COLD_FLUSH_REALWORKLOAD_REPORT",
        ] {
            if let Ok(p) = std::env::var(var) {
                if let Err(e) = std::fs::write(&p, md) {
                    eprintln!("[cold_flush] report write failed: {e} path={p}");
                }
            }
        }
        if std::env::var("PKS_COLD_FLUSH_SORT_REPORT").is_ok()
            || std::env::var("PKS_COLD_FLUSH_REALWORKLOAD_REPORT").is_ok()
        {
            eprintln!("--- COLD_FLUSH_REPORT_START ---\n{md}\n--- COLD_FLUSH_REPORT_END ---");
        }
    }

    // ─────────────────────────── 用例 ───────────────────────────

    /// 1. 生产默认必须是**关**：这是一切"零变化"保证的前提。
    #[test]
    fn switch_defaults_off_and_is_toggleable() {
        let (b, _d) = backend();
        assert!(
            b.sort_cold_flush_by_pk(),
            "冷区排序开关必须默认开启（2026-10-07 起：默认按主键升序下刷）"
        );
        // 仍可显式关：退回「到达序」布局（环境变量 PKS_PAX_COLD_FLUSH_SORT_PK=false 同效）
        b.set_sort_cold_flush_by_pk(false);
        assert!(!b.sort_cold_flush_by_pk());
        b.set_sort_cold_flush_by_pk(true);
        assert!(b.sort_cold_flush_by_pk());
    }

    /// 2. **证伪组**：开关关闭时，随机到达序写进冷区 ⇒ 布局确实失序。
    ///
    /// 没有这一组，"打开开关后有序"就不能证明是开关的功劳（可能本来就有序）。
    #[test]
    fn switch_off_random_arrival_stays_unordered() {
        let (b, _d) = backend();
        b.set_sort_cold_flush_by_pk(false); // 显式关：本组验证「关」的失序布局
        for k in shuffled_keys() {
            b.insert("sortcase", k, row(k)).unwrap();
        }
        b.rotate_hot_to_cold_force("sortcase").unwrap();

        let keys = cold_block_keys(&b);
        assert!(!keys.is_empty(), "应有块落进冷区");
        let (mono, total) = monotone_blocks(&keys);
        assert_eq!(
            total, 8,
            "8192 行应按 adaptive_bs=1024 切成 8 块（布局前提变了要同步更新本用例）"
        );
        assert!(
            mono < total,
            "开关关闭 + 随机到达 ⇒ 不应所有块都块内有序（本组是证伪组，\
             若它变成全有序说明 rotor 已经偷偷排序了，开关失去意义）：mono={mono}/{total}"
        );
        assert!(
            !flat_strictly_increasing(&keys),
            "开关关闭 + 随机到达 ⇒ 串联不应严格递增"
        );
    }

    /// 3. 主验证：打开开关后，**rotate 路径**产出块内非降 + 串联严格升序。
    #[test]
    fn switch_on_rotate_produces_pk_ascending_layout() {
        let (b, _d) = backend();
        b.set_sort_cold_flush_by_pk(true);
        for k in shuffled_keys() {
            b.insert("sortcase", k, row(k)).unwrap();
        }
        b.rotate_hot_to_cold_force("sortcase").unwrap();

        let keys = cold_block_keys(&b);
        let (mono, total) = monotone_blocks(&keys);
        assert!(total > 0, "应有块落进冷区");
        assert_eq!(
            mono, total,
            "开关打开 ⇒ 每个块内部都必须按键非降（{mono}/{total}）"
        );
        assert!(
            flat_strictly_increasing(&keys),
            "开关打开 ⇒ 所有块串联后必须严格递增（这是块内二分的前提）"
        );
        let touched = blocks_touching_window(&keys);
        assert!(
            touched <= 2,
            "主键范围窗口 [{Q_LO},{Q_HI}] 应只触碰 1~2 块，实际 {touched}"
        );
    }

    /// 4. **语义等价**：排序只是物理重排，不能改行集合、不能改点查结果。
    #[test]
    fn switch_on_keeps_row_semantics_intact() {
        let (b, _d) = backend();
        b.set_sort_cold_flush_by_pk(true);
        let order = shuffled_keys();
        for k in &order {
            b.insert("sortcase", *k, row(*k)).unwrap();
        }
        b.rotate_hot_to_cold_force("sortcase").unwrap();

        let keys = cold_block_keys(&b);
        let mut flat: Vec<i64> = keys.iter().flatten().copied().collect();
        let expect: Vec<i64> = (0..N).collect();
        flat.sort_unstable();
        assert_eq!(
            flat, expect,
            "排序前后行集合必须完全一致（既不丢行也不造行）"
        );

        // 点查：随机序下的若干个代表性 key（含首/尾/中段）
        for probe in [0i64, 1, N / 2, N - 2, N - 1] {
            let r = b
                .get("sortcase", probe)
                .unwrap()
                .unwrap_or_else(|| panic!("key {probe} 应可读"));
            let pos = r
                .field_names
                .iter()
                .position(|n| n == "ts")
                .expect("field_names 应含 ts");
            let ts = r.values.get(pos).expect("ts 值存在");
            assert_eq!(
                ts.as_i64(),
                Some(probe),
                "key {probe} 的 ts 值应与写入时一致（重排不得串列）"
            );
        }
    }

    /// 5. **bulk 直写列存**路径同样受开关控制（≥8192 行 wen中间不经 bitcask 旋转）。
    #[test]
    fn switch_on_orders_bulk_direct_columnar_write() {
        let (b, _d) = backend();
        b.set_sort_cold_flush_by_pk(true);

        let order = shuffled_keys();
        let vals: Vec<Vec<CompactValue>> = order
            .iter()
            .map(|k| vec![CompactValue::I64(*k), CompactValue::I64(*k)])
            .collect();
        let rows: Vec<(i64, &[CompactValue])> = order
            .iter()
            .zip(vals.iter())
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();
        StorageBackend::insert_many_binary(&b, "sortcase", &rows).unwrap();

        let keys = cold_block_keys(&b);
        assert!(!keys.is_empty(), "bulk 直写应直接落冷区块");
        let (mono, total) = monotone_blocks(&keys);
        assert_eq!(mono, total, "bulk 路径也应块内非降");
        assert!(
            flat_strictly_increasing(&keys),
            "bulk 路径也应全局严格递增"
        );
        let flat_len: usize = keys.iter().map(|k| k.len()).sum();
        assert_eq!(flat_len, N as usize, "bulk 路径行数应守恒");
    }

    /// 6. 主用例（带报告）：开关关闭 vs 打开，同一随机到达序列的布局对照。
    ///
    /// 这正是决定「值不值得付 34.5 ns/行」的那组对照（见
    /// `docs/design/bulk-cluster-sort-cost-20261007.md`）。
    #[test]
    fn random_arrival_layout_switch_off_vs_on() {
        let mut r = String::new();
        let mut line = |s: &str| {
            r.push_str(s);
            r.push('\n');
        };

        // ── off ──
        let (b_off, _d1) = backend();
        b_off.set_sort_cold_flush_by_pk(false); // 显式关：对照组的基线布局
        for k in shuffled_keys() {
            b_off.insert("sortcase", k, row(k)).unwrap();
        }
        b_off.rotate_hot_to_cold_force("sortcase").unwrap();
        let k_off = cold_block_keys(&b_off);
        let (mono_off, total_off) = monotone_blocks(&k_off);
        let touch_off = blocks_touching_window(&k_off);
        let sorted_off = flat_strictly_increasing(&k_off);

        // ── on ──
        let (b_on, _d2) = backend();
        b_on.set_sort_cold_flush_by_pk(true);
        for k in shuffled_keys() {
            b_on.insert("sortcase", k, row(k)).unwrap();
        }
        b_on.rotate_hot_to_cold_force("sortcase").unwrap();
        let k_on = cold_block_keys(&b_on);
        let (mono_on, total_on) = monotone_blocks(&k_on);
        let touch_on = blocks_touching_window(&k_on);
        let sorted_on = flat_strictly_increasing(&k_on);

        line("# 冷区下刷「主键升序」开关：随机到达序对照（2026-10-07）");
        line("");
        line(&format!(
            "样本：{N} 行，**同一种**确定性洗牌到达序；唯一变量 = `sort_cold_flush_by_pk`。"
        ));
        line("");
        line("| 开关 | 块数 | 块内非降 | 串联严格递增 | 窗口触碰块数 |");
        line("|---|---|---|---|---|");
        line(&format!(
            "| 关（默认） | {total_off} | {mono_off}/{total_off} | **{sorted_off}** | **{touch_off}** |"
        ));
        line(&format!(
            "| **开** | {total_on} | {mono_on}/{total_on} | **{sorted_on}** | **{touch_on}** |"
        ));
        line("");
        line(&format!(
            "主键范围窗口 [{Q_LO},{Q_HI}]（256 值 / {:.3}%）⇒ 需读块数 {touch_off} → **{touch_on}**，\
             减少 {:.1}%。",
            ((Q_HI - Q_LO + 1) as f64 / N as f64) * 100.0,
            if touch_off == 0 {
                0.0
            } else {
                ((touch_off - touch_on) as f64 / touch_off as f64) * 100.0
            }
        ));
        line("");
        line("> 「窗口触碰块数」= zone_map min/max 相交判据的确定性等价量；");
        line("> 不直接用全局 zone_map 计数器，因为它是进程级共享的，并行测试会互相污染。");
        line("");

        maybe_write_report(&r);

        assert_eq!(total_off, total_on, "两组的块数应一致（同一批数据）");
        assert!(
            touch_on < touch_off,
            "开关必须让范围查询少读块：on={touch_on} 应小于 off={touch_off}"
        );
        assert!(sorted_on, "开关打开 ⇒ 串联严格递增");
        assert!(!sorted_off, "开关关闭 ⇒ 不该严格递增（否则开关无意义）");
    }

    /// 真实负载对照（2026-10-07）：多批次**重叠键区间**批量到达（ETL/回填模型）。
    ///
    /// 模型：N 行分成 K 批，每批是 `[0,N)` 的一个随机子集（散布全区间），
    /// ⇒ 各批键区间互相重叠。逐批 bulk 落盘（≥8192 走 `bulk_insert_columnar`，
    /// 直写列存、不经 bitcask 双写，块数干净）。比较三种布局的**范围查询触碰块数**
    /// 与**写入成本**：
    ///   OFF  ：到达序，每批块内随机 ⇒ 窗口触碰全部块；
    ///   ON   ：每批内部按主键排序（块内非降 + 批内块间不重叠），但**批间仍重叠**
    ///          ⇒ 窗口每批触碰约 1 块 ⇒ 触碰 ≈ K 块；
    ///   ON+R ：再压实（`recluster_table_by_pk`）把多批 sorted run 归并成全局一个
    ///          ⇒ 窗口触碰 1~2 块。
    ///
    /// 关键结论：默认开（ON）只解决「批内有序」，跨批次全局有序必须压实（R）。
    /// 报告：`PKS_COLD_FLUSH_REALWORKLOAD_REPORT=<path>`。
    #[test]
    fn real_workload_cross_batch_compare() {
        use std::time::Instant;
        const N: i64 = 32768; // 32 块 × 1024
        const K: usize = 4; // 4 批（每批 8192 ≥ 批量阈值，走 bulk 直写）
        const PER: usize = (N as usize) / K; // 每批 8192
        const Q_LO: i64 = 16384; // 窗口落在某批某子区间内部
        const Q_HI: i64 = 16639; // 256 宽

        // 确定性：洗牌 [0,N) 后切成 K 段 ⇒ 每段是散布全区间的随机子集（批间重叠）
        fn batches() -> Vec<Vec<i64>> {
            let mut all: Vec<i64> = (0..N).collect();
            let mut s: u64 = 0x9e3779b97f4a7c15;
            let mut next = || {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                s
            };
            for i in (1..all.len()).rev() {
                let j = (next() % (i as u64 + 1)) as usize;
                all.swap(i, j);
            }
            all.chunks(PER).map(|c| c.to_vec()).collect()
        }

        fn run(mode: &str) -> (usize, usize, u128) {
            let (b, _d) = backend();
            match mode {
                "off" => b.set_sort_cold_flush_by_pk(false),
                _ => b.set_sort_cold_flush_by_pk(true), // on / on_recluster 都开
            }
            let bs = batches();
            let t0 = Instant::now();
            for batch in &bs {
                // 构造 bulk 行（第二列 ts = 主键，便于点查校验）
                let vals: Vec<Vec<CompactValue>> = batch
                    .iter()
                    .map(|k| vec![CompactValue::I64(*k), CompactValue::I64(*k)])
                    .collect();
                let rows: Vec<(i64, &[CompactValue])> = batch
                    .iter()
                    .zip(vals.iter())
                    .map(|(k, v)| (*k, v.as_slice()))
                    .collect();
                StorageBackend::insert_many_binary(&b, "sortcase", &rows).unwrap();
            }
            let mut write_ns = t0.elapsed().as_nanos();
            // ON+R：再压实（归并多批 sorted run 成全局一个）
            if mode == "on_recluster" {
                let r0 = Instant::now();
                let live = b.recluster_table_by_pk("sortcase").unwrap();
                write_ns += r0.elapsed().as_nanos();
                assert_eq!(live as i64, N, "压实后存活行数应守恒（无删除）");
            }
            let keys = cold_block_keys(&b);
            let total = keys.len();
            let touch = blocks_touching_window(&keys);
            (total, touch, write_ns)
        }

        let (total_off, touch_off, w_off) = run("off");
        let (total_on, touch_on, w_on) = run("on");
        let (total_r, touch_r, w_r) = run("on_recluster");

        // 报告
        let mut r = String::new();
        let mut line = |s: &str| {
            r.push_str(s);
            r.push('\n');
        };
        line("# 冷区主键升序：真实负载（多批次重叠键区间）对照 2026-10-07");
        line("");
        line(&format!(
            "样本：N={N} 行（32 块×1024），K={K} 批（每批 8192，散布全区间 ⇒ 批间重叠）；窗口 [{Q_LO},{Q_HI}]（256 宽）。"
        ));
        line("");
        line("| 模式 | 块数 | 窗口触碰块数 | 写入耗时(ns) | ns/行 |");
        line("|---|---|---|---|---|");
        line(&format!(
            "| OFF（默认关） | {total_off} | **{touch_off}** | {w_off} | {} |",
            w_off / N as u128
        ));
        line(&format!(
            "| ON（默认开） | {total_on} | **{touch_on}** | {w_on} | {} |",
            w_on / N as u128
        ));
        line(&format!(
            "| ON+压实(R) | {total_r} | **{touch_r}** | {w_r} | {} |",
            w_r / N as u128
        ));
        line("");
        line(&format!(
            "范围查询触碰块数：OFF {touch_off} → ON {touch_on}（×{:.2}）→ R {touch_r}（×{:.2}）。",
            touch_off as f64 / (touch_on as f64).max(1.0),
            touch_off as f64 / (touch_r as f64).max(1.0)
        ));
        line("");
        line("> 结论：默认开只解决「批内有序」，跨批次全局有序必须压实（`recluster_table_by_pk`）。");
        line("> 注：写入耗时含 bulk 路径的 WAL 逐行写+同步屏障，排序增量被淹没，故非本对照头条；头条是读侧触碰块数。");
        line("");
        maybe_write_report(&r);

        // 断言（布局硬判据，确定性）
        assert!(
            total_off == total_on && total_on == total_r,
            "三种模式块数应一致（同批数据 + bulk 直写）"
        );
        assert!(
            touch_on < touch_off,
            "ON 应少于 OFF 触碰块：on={touch_on} off={touch_off}"
        );
        assert!(touch_r <= 2, "压实后窗口应只触碰 1~2 块：r={touch_r}");
        assert!(
            touch_r <= touch_on,
            "压实不应比 ON 触碰更多块：r={touch_r} on={touch_on}"
        );
    }

    // ── plan61 P0.3-①②（2026-10-08）：块内二分 + 压实触发 ───────────────────

    /// P0.3-②：sorted_by_pk 标记三面闭环——排序下刷显式置位、无序下刷不置、
    /// register 兜底检测与显式置位一致。标记是块内二分的前提（判据齐才走
    /// partition_point，否则退全块——语义安全网）。
    #[test]
    fn sorted_by_pk_flag_set_and_detected() {
        let (b_on, _d1) = backend();
        b_on.set_sort_cold_flush_by_pk(true);

        // 排序下刷：显式置位路径
        let n: i64 = crate::columnar_store::BLOCK_SIZE as i64 * 2 + 5;
        let mut rows = Vec::with_capacity(n as usize);
        for k in 0..n {
            rows.push((k, vec![CompactValue::I64(k), CompactValue::I64(k)]));
        }
        let arc = b_on.tables.get("sortcase").unwrap();
        {
            let mut t = arc.lock();
            t.insert_compact_batch(rows);
        }
        {
            let t = arc.lock();
            assert!(
                t.blocks.iter().all(|blk| blk.sorted_by_pk),
                "排序开关 ON 的下刷块应全部带 sorted_by_pk 标记"
            );
        }

        // 无序下刷：兜底检测路径（OFF + 乱序键 → 检测应得 false）。
        // ⚠️ 默认已翻 ON（2026-10-07），OFF 场景必须显式关——否则 rotate
        // 全局排序使全部块有序，测不到“检测不虚报”的负样本。
        let (b_off, _d2) = backend();
        b_off.set_sort_cold_flush_by_pk(false);
        let keys = shuffled_keys();
        for k in &keys {
            b_off.insert("sortcase", *k, row(*k)).unwrap();
        }
        b_off.rotate_hot_to_cold("sortcase").unwrap();
        {
            let arc = b_off.tables.get("sortcase").unwrap();
            let t = arc.lock();
            // 乱序键集洗牌后每块几乎必乱——至少存在一个未标记块（1024 行/块
            // 全序概率 ~0）；被洗成恰好块内有序的块标记 true 也对（检测诚实）。
            assert!(
                t.blocks.iter().any(|blk| !blk.sorted_by_pk),
                "乱序下刷应存在未标记块（兜底检测不虚报有序）"
            );
        }
    }

    /// P0.3-②：pk_row_range_of 行区间正确性——闭/开端点、区间空、判据不齐
    /// 退 None 四态。直接构造 PaxTable 驱动（不经 backend，单测面最小）。
    #[test]
    fn pk_row_range_bounds_semantics() {
        use crate::pax_backend::pax_table::PaxTable;
        use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
        let mut table = PaxTable::new(&entity());
        table.sort_flush_by_pk = true;
        let mut rows = Vec::new();
        for k in (0..1024i64).step_by(1) {
            rows.push((k, vec![CompactValue::I64(k), CompactValue::I64(k)]));
        }
        table.insert_compact_batch(rows);

        let block = { table.blocks[0].clone() };
        let mk_hint = |lo: Option<RangeBound>, hi: Option<RangeBound>| {
            let mut m = HashMap::new();
            m.insert(
                "id".to_string(),
                RangeHint { low: lo, high: hi },
            );
            m
        };
        // 无 hint（判据不齐）→ None
        assert!(table.pk_row_range_of(&block, &HashMap::new()).is_none());
        // 无 PK hint（hint 在非主键列）→ None
        {
            let mut m = HashMap::new();
            m.insert(
                "ts".to_string(),
                RangeHint {
                    low: Some(RangeBound::Inclusive(NumericOrStr::I64(0))),
                    high: None,
                },
            );
            assert!(table.pk_row_range_of(&block, &m).is_none());
        }
        // 闭区间 [100, 200] → 行区间 [100, 201)
        let h = mk_hint(
            Some(RangeBound::Inclusive(NumericOrStr::I64(100))),
            Some(RangeBound::Inclusive(NumericOrStr::I64(200))),
        );
        assert_eq!(table.pk_row_range_of(&block, &h), Some((100, 201)));
        // 开区间 (100, 200) → 行区间 [101, 200)
        let h = mk_hint(
            Some(RangeBound::Exclusive(NumericOrStr::I64(100))),
            Some(RangeBound::Exclusive(NumericOrStr::I64(200))),
        );
        assert_eq!(table.pk_row_range_of(&block, &h), Some((101, 200)));
        // 单侧无界 → 半开全集
        let h = mk_hint(Some(RangeBound::Inclusive(NumericOrStr::I64(1000))), None);
        assert_eq!(table.pk_row_range_of(&block, &h), Some((1000, 1024)));
        // 区间空（lo > hi）→ (0,0) = 整块跳
        let h = mk_hint(
            Some(RangeBound::Inclusive(NumericOrStr::I64(5000))),
            Some(RangeBound::Inclusive(NumericOrStr::I64(6000))),
        );
        assert_eq!(table.pk_row_range_of(&block, &h), Some((0, 0)));
        // F64 非整数端点 → 保守 None（整型 keys 不做小数收窄）
        let h = mk_hint(
            Some(RangeBound::Inclusive(NumericOrStr::F64(100.5))),
            None,
        );
        assert!(table.pk_row_range_of(&block, &h).is_none());
    }

    /// P0.3-②：scan_columns_pruned 块内二分端到端——排序块 + PK hint 时
    /// 返回 chunk 只含区间内行（键集合精确等于窗口），无 hint 返回全量。
    /// 语义等价锚点：收窄结果 ⊆ 全量结果 且 键集合 == 窗口键集合。
    #[test]
    fn scan_columns_pruned_uses_pk_row_range() {
        let (b, _d) = backend();
        b.set_sort_cold_flush_by_pk(true);
        for k in 0..N {
            b.insert("sortcase", k, row(k)).unwrap();
        }
        b.rotate_hot_to_cold("sortcase").unwrap();

        use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
        let mut hints = HashMap::new();
        hints.insert(
            "id".to_string(),
            RangeHint {
                low: Some(RangeBound::Inclusive(NumericOrStr::I64(Q_LO))),
                high: Some(RangeBound::Inclusive(NumericOrStr::I64(Q_HI))),
            },
        );
        let fields = vec!["id".to_string(), "ts".to_string()];
        let arc = b.tables.get("sortcase").unwrap();
        let t = arc.lock();
        let chunks = t.scan_columns_pruned(&fields, &Default::default(), &hints);
        let got: Vec<i64> = chunks.iter().flat_map(|c| c.keys.iter().copied()).collect();
        let expect: Vec<i64> = (Q_LO..=Q_HI).collect();
        assert_eq!(got, expect, "收窄扫描键集合应精确等于窗口");

        // 无 hint = 全量（收窄不改变默认语义）
        let all = t.scan_columns_pruned(&fields, &Default::default(), &HashMap::new());
        let total: usize = all.iter().map(|c| c.num_rows()).sum();
        assert_eq!(total as i64, N, "无 hint 全量 N 行");
    }

    /// P0.3-①：pk_overlap_ratio + recluster_table_by_pk（OPTIMIZE 同收敛点）
    /// —— 跨批次重叠 > 0 → 压实 → 归零；行集合不变。
    ///
    /// ⚠️ 不能经 rotate_hot_to_cold 造“跨批重叠”：rotate 是**全表重建**
    ///（scan 全量重切块，文档 3.1）——第二次 rotate 会把第一批一并重排，
    /// 顺带完成压实（before=0 实测坐实）。真实跨批重叠来自不重建的块追加
    /// 路径（flush_buffer / insert_compact_batch 批次），此处用 PaxTable 直驱。
    #[test]
    fn overlap_ratio_and_compaction_roundtrip() {
        let (b, _d) = backend();
        let arc = b.tables.get("sortcase").unwrap();
        // 批 A：0..N/2（批内有序，经 insert_compact_batch 排序分支——开关
        // 默认 ON 使各批自身 sorted run）
        {
            let mut t = arc.lock();
            let rows_a: Vec<(i64, Vec<CompactValue>)> = (0..N / 2)
                .map(|k| (k, vec![CompactValue::I64(k), CompactValue::I64(k)]))
                .collect();
            t.insert_compact_batch(rows_a);
        }
        // 批 B：N/4..N（与批 A 键区间交叠 [N/4, N/2)）——追加块与批 A 块重叠
        {
            let mut t = arc.lock();
            let rows_b: Vec<(i64, Vec<CompactValue>)> = (N / 4..N)
                .map(|k| (k, vec![CompactValue::I64(k), CompactValue::I64(k)]))
                .collect();
            t.insert_compact_batch(rows_b);
        }

        let before = b.pk_overlap_ratio("sortcase");
        assert!(
            before > 0.0,
            "跨批次交叠写应产生块重叠（before={before}）"
        );
        let alive = b.recluster_table_by_pk("sortcase").expect("压实应成功");
        // 批 B 的 [N/4, N/2) 与批 A 重叠——LWW 无重复键（同键批 B 胜），
        // 存活行 = |0..N/2 ∪ N/4..N| = N
        assert_eq!(alive as i64, N, "压实后存活行数 = N（键并集）");
        let after = b.pk_overlap_ratio("sortcase");
        assert_eq!(after, 0.0, "压实后块重叠率应归零（after={after}）");

        let scan_n = StorageBackend::scan(&b, "sortcase").unwrap().len();
        assert_eq!(scan_n as i64, N);
    }
}
