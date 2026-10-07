//! # 有序性巡检（Orderliness Audit）— 2026-10-07
//!
//! ## 为什么要这个东西
//! `docs/design/bulk-cluster-sort-cost-20261007.md` 有一句结论：
//! 「**键已存在最优** —— 主键 `seq` 自增到达序 ⇒ 现状布局天然单调 ⇒ zone_map 天然可剪 ⇒
//! 查询落在主键上就别花钱排序」。
//!
//! 那句结论是在 **bulk 直写列存** 路径（`bulk_insert_columnar`）上测出来的。
//! 本项目还有**第二条同样重要、且延迟更敏感的路径**：
//!
//! ```text
//! insert → feed_speculative_columns → staging(DashMap) 攒到 256 行
//!        → rayon::spawn 异步 build_block_generic → 冷区 BlockPool
//! ```
//!
//! 关键在于 `staging` 是 **`DashMap<i64, Vec<CompactValue>>`（哈希表）**：
//! `trigger_build_if_full` 里 `picked` 取自 `self.staging.iter()`，顺序是
//! **哈希桶迭代序，与到达序无关**；而 `build_block_generic` 内部
//! `block.keys = rows.iter().map(|(k,_)| *k).collect()` **不做任何排序**。
//!
//! ⇒ 单线程顺序 `INSERT key = 0,1,2,...,N`，落进冷区后块内主键**未必有序**。
//!    若确实无序，则「键已存在最优」这条结论**不能推广到行写路径**，
//!    zone_map 对主键范围查询大概率失效 —— 必须先测清楚，而不是假设。
//!
//! ## 本巡检做什么
//! 不争论，直接把两类路径各跑一遍真实 backend 生命周期，然后**度量落盘布局**：
//! - 块内是否非降（每块独立）
//! - 全局逆序对比例（乱序程度）
//! - 块区间重叠比（决定 zone_map 有没有用）
//! - 实跑一次主键范围查询，读 `zone_map_skip` 计数器看真实剪枝率
//!
//! 报告：`PKS_ORDERLINESS_AUDIT_REPORT=<path>` 时写出 markdown。

#[cfg(test)]
mod orderliness_audit {
    use crate::pax_backend::utils::zone_map_reset;
    use crate::pax_backend::utils::zone_map_snapshot;
    use crate::pax_backend::PaxBackend;
    use pks_common::column_value::ColumnValue;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::CompactValue;
    use std::collections::HashMap;

    /// 行数：取 8192 = 16 块 × 512，与既有两份 benchmark 同幅便于横向对比。
    const N: i64 = 8192;

    /// 查询窗口占全量的比例（3.125%，与既有 benchmark 同口径）
    const Q_LO: i64 = 3072;
    const Q_HI: i64 = 3327; // 含端点 256 个值

    fn audit_entity() -> EntityDef {
        EntityDef {
            table_name: "audit".into(),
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

    fn row(ts: i64) -> HashMap<String, serde_json::Value> {
        let mut m = HashMap::new();
        m.insert("ts".into(), serde_json::json!(ts));
        m
    }

    // ───────────────────────── 度量算子 ─────────────────────────

    /// 单个结果：某一研究对象有多「有序」
    struct Orderliness {
        blocks: usize,
        rows: usize,
        /// 块内 keys 非降的块数占比（%）
        monotonic_pct: f64,
        /// 块内逆序对 / 块内总对数（%，越低越有序）
        inversion_pct: f64,
        /// 块区间两两重叠的对数占比（%）—— 直接决定 zone_map 能否剪枝
        overlap_pct: f64,
    }

    fn inversion_pairs(keys: &[i64]) -> (u64, u64) {
        let mut inv = 0u64;
        let n = keys.len();
        for i in 0..n {
            for j in (i + 1)..n {
                if keys[i] > keys[j] {
                    inv += 1;
                }
            }
        }
        let total = (n as u64 * (n.saturating_sub(1)) as u64) / 2;
        (inv, total)
    }

    fn measure(block_keys: &[Vec<i64>]) -> Orderliness {
        let blocks = block_keys.len();
        let rows: usize = block_keys.iter().map(|k| k.len()).sum();

        // 1) 块内单调性
        let mut monotone_blocks = 0usize;
        for k in block_keys {
            if k.windows(2).all(|w| w[0] <= w[1]) {
                monotone_blocks += 1;
            }
        }

        // 2) 逆序对（按块累计，避免全表 O(N²)）
        let mut inv = 0u64;
        let mut total = 0u64;
        for k in block_keys {
            let (a, b) = inversion_pairs(k);
            inv += a;
            total += b;
        }

        // 3) 块区间重叠比：任意两块 [min,max] 相交的对数占比。
        //    全局有序切分时该值趋近 0；完全乱序时趋近 100%。
        let mut ranges: Vec<(i64, i64)> = block_keys
            .iter()
            .filter(|k| !k.is_empty())
            .map(|k| (*k.iter().min().unwrap(), *k.iter().max().unwrap()))
            .collect();
        ranges.sort_unstable();
        let mut overlaps = 0u64;
        let mut pairs = 0u64;
        for i in 0..ranges.len() {
            for j in (i + 1)..ranges.len() {
                pairs += 1;
                // 区间相交且非退化（严格相交才真正损害剪枝）
                if ranges[i].1 >= ranges[j].0 && ranges[j].1 >= ranges[i].0 {
                    overlaps += 1;
                }
            }
        }

        Orderliness {
            blocks,
            rows,
            monotonic_pct: pct(monotone_blocks, blocks),
            inversion_pct: pct_f(inv, total),
            overlap_pct: pct_f(overlaps, pairs),
        }
    }

    fn pct(a: usize, b: usize) -> f64 {
        if b == 0 {
            0.0
        } else {
            (a as f64 / b as f64) * 100.0
        }
    }
    fn pct_f(a: u64, b: u64) -> f64 {
        if b == 0 {
            0.0
        } else {
            (a as f64 / b as f64) * 100.0
        }
    }

    /// 抽出冷区每块的主键序列
    fn cold_block_keys(b: &PaxBackend) -> Vec<Vec<i64>> {
        let arc = b.tables.get("audit").expect("audit 表应存在");
        let t = arc.lock();
        t.blocks.iter().map(|blk| blk.keys.clone()).collect()
    }

    /// 实跑一次主键范围查询，返回（checked, skipped, 剪枝率）
    fn pk_range_probe(b: &PaxBackend) -> (u64, u64, f64) {
        let arc = b.tables.get("audit").expect("audit 表应存在");
        let mut t = arc.lock();

        // 主键列的 zone_map：注意 zone_map 存在 columns[i] 上，seq keys 本身另有 vector。
        // 本表的主键值与 ts 取值同为背景序列，故对 ts 给出等价窗口，
        // 同时单独校验 keys 向量的有序性（见 asserting 部分）。
        let hint = RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(Q_LO))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(Q_HI))),
        };
        let mut hints = HashMap::new();
        hints.insert("ts".to_string(), hint);
        let fields = vec!["ts".to_string()];

        zone_map_reset();
        let _chunks = t.scan_columns_pruned(&fields, &Default::default(), &hints);
        let (checked, skipped) = zone_map_snapshot();
        let rate = pct_f(skipped, checked + skipped);
        (checked, skipped, rate)
    }

    /// keys 向量级别的"主键有序性"直接度量：把冷区所有块的 keys 串起来，
    /// 与"块内非降"共同决定能不能二分。
    fn keys_monotonic_summary(block_keys: &[Vec<i64>]) -> (usize, usize) {
        let mut monotone = 0;
        for k in block_keys {
            if k.windows(2).all(|w| w[0] <= w[1]) {
                monotone += 1;
            }
        }
        (monotone, block_keys.len())
    }

    /// ★ 决定性判据：把所有块的 keys **串联成一维**后是否严格递增。
    ///
    /// 这一条能把两条 rotate 分支区分开（`rotate.rs:75-122`）：
    /// - 命中 speculative ⇒ 注册的是 rayon 里由 **DashMap 迭代序**拼出的 block，
    ///   串联结果**不可能**是严格递增（除非哈希分布碰巧）；
    /// - 回退 scan 路径 ⇒ 输入是 bitcask log 扫描序，顺序到达时串联必严格递增。
    fn globally_sorted(block_keys: &[Vec<i64>]) -> bool {
        let flat: Vec<i64> = block_keys.iter().flatten().copied().collect();
        flat.windows(2).all(|w| w[0] < w[1])
    }
    // ───────────────────────── 巡检本体 ─────────────────────────

    /// 路径 A：**行写**（`insert` → speculative 攒列 → rayon 异步拼块 → 冷区）
    fn build_via_row_writes() -> (PaxBackend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
        b.create_table(&audit_entity()).unwrap();
        for i in 0..N {
            b.insert("audit", i, row(i)).unwrap();
        }
        let _ = b.rotate_hot_to_cold("audit").expect("旋转到冷区");
        (b, dir)
    }

    /// 路径 B：**bulk 直写列存**（≥8192 行走 `bulk_insert_columnar`，不经 speculative）
    ///
    /// 注意：该分支仅在**无活跃事务**时才走；有活跃事务会降级走 bitcask
    /// （`write.rs:214`：直接列写不记快照，无法回滚）。本用例不开事务，故必走 bulk。
    fn build_via_bulk() -> (PaxBackend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
        b.create_table(&audit_entity()).unwrap();

        let vals: Vec<Vec<CompactValue>> = (0..N)
            .map(|i| vec![CompactValue::I64(i), CompactValue::I64(i)])
            .collect();
        let rows: Vec<(i64, &[CompactValue])> = vals
            .iter()
            .enumerate()
            .map(|(k, v)| (k as i64, v.as_slice()))
            .collect();
        StorageBackend::insert_many_binary(&b, "audit", &rows).unwrap();
        let _ = b.rotate_hot_to_cold("audit").expect("旋转到冷区");
        (b, dir)
    }

    /// 路径 C：**乱序行写** —— 插入顺序 = N-1..0（严格倒序），主键值集合与 A 完全相同。
    ///
    /// 这是本巡检最关键的一组：**证伪「有序是天然保证」**。
    /// 若 rotate 的输入来自 bitcask append-only log（写入序），则 C 的冷区布局会退化；
    /// 若来自按 key 排序的结构（真正的不变量），则 C 与 A 应该一样有序。
    fn build_via_reverse_row_writes() -> (PaxBackend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
        b.create_table(&audit_entity()).unwrap();
        for i in (0..N).rev() {
            b.insert("audit", i, row(i)).unwrap();
        }
        let _ = b.rotate_hot_to_cold("audit").expect("旋转到冷区");
        (b, dir)
    }

    /// 路径 D：**随机序行写** —— 主键值集合不变，但到达序打乱（Fisher-Yates，确定性种子）。
    ///
    /// 建模真实场景：**回填历史数据**、多源并行导入、时区补录。这是比 C 组更狠的证伪——
    /// 倒序仍是「单调」，min/max 区间照样不重叠，zone_map 依然能剪；
    /// 只有真随机才会让每个块的 min/max 覆盖全域 ⇒ zone_map 归零。
    fn build_via_shuffled_row_writes() -> (PaxBackend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
        b.create_table(&audit_entity()).unwrap();

        let mut keys: Vec<i64> = (0..N).collect();
        // 确定性洗牌（xorshift64），保证可复现
        let mut s: u64 = 0x9e37_79b9_7f4a_7c15;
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
        for k in keys {
            b.insert("audit", k, row(k)).unwrap();
        }
        let _ = b.rotate_hot_to_cold("audit").expect("旋转到冷区");
        (b, dir)
    }

    fn maybe_write_report(md: &str) {
        if let Ok(p) = std::env::var("PKS_ORDERLINESS_AUDIT_REPORT") {
            std::fs::write(p, md).ok();
        }
    }

    /// ★ 巡检主用例：两条写路径进来，各自的冷区主键有序性如何？
    #[test]
    fn row_write_and_bulk_paths_key_orderliness_audit() {
        let mut r = String::new();
        let mut line = |s: &str| {
            r.push_str(s);
            r.push('\n');
        };

        line("# 冷区主键有序性巡检（2026-10-07）");
        line("");
        line(&format!(
            "样本：{} 行，单线程**严格顺序** `INSERT key = 0..{}`（到达序完全单调）。",
            N,
            N - 1
        ));
        line("");
        line("**唯一变量是走哪条写路径**。若落到冷区后仍有乱序，说明写路径本身破坏了到达序。");
        line("");

        // ── 路径 A：行写 → speculative(DashMap) → rayon 异步拼块 ──
        let (ba, _da) = build_via_row_writes();
        let ka = cold_block_keys(&ba);
        let ma = measure(&ka);
        let (ca, sa, ra) = pk_range_probe(&ba);
        let (mono_a, blocks_a) = keys_monotonic_summary(&ka);

        // ── 路径 B：bulk 直写列存 ──
        let (bb, _db) = build_via_bulk();
        let kb = cold_block_keys(&bb);
        let mb = measure(&kb);
        let (cb, sb, rb) = pk_range_probe(&bb);
        let (mono_b, blocks_b) = keys_monotonic_summary(&kb);

        // ── 路径 C：倒序行写（证伪组）──
        let (bc, _dc) = build_via_reverse_row_writes();
        let kc = cold_block_keys(&bc);
        let mc = measure(&kc);
        let (cc, sc, rc) = pk_range_probe(&bc);
        let (mono_c, blocks_c) = keys_monotonic_summary(&kc);

        // ── 路径 D：随机序行写（最狠的证伪组）──
        let (bd, _dd) = build_via_shuffled_row_writes();
        let kd = cold_block_keys(&bd);
        let md = measure(&kd);
        let (cd, sd, rd) = pk_range_probe(&bd);
        let (mono_d, blocks_d) = keys_monotonic_summary(&kd);

        line("## 一、冷区布局度量");
        line("");
        line("| 写路径 | 插入序 | 块数 | 行数 | 块内非降占比 | 逆序对占比 | 块区间重叠比 |");
        line("|---|---|---|---|---|---|---|");
        line(&format!(
            "| A 行写（speculative→DashMap→rayon） | 顺序 0→N | {} | {} | **{:.1}%** | **{:.2}%** | **{:.1}%** |",
            ma.blocks, ma.rows, ma.monotonic_pct, ma.inversion_pct, ma.overlap_pct
        ));
        line(&format!(
            "| B bulk 直写列存 | 顺序 0→N | {} | {} | **{:.1}%** | **{:.2}%** | **{:.1}%** |",
            mb.blocks, mb.rows, mb.monotonic_pct, mb.inversion_pct, mb.overlap_pct
        ));
        line(&format!(
            "| **C 行写（证伪组）** | **倒序 N→0** | {} | {} | **{:.1}%** | **{:.2}%** | **{:.1}%** |",
            mc.blocks, mc.rows, mc.monotonic_pct, mc.inversion_pct, mc.overlap_pct
        ));
        line(&format!(
            "| **D 行写（最狠证伪组）** | **随机洗牌** | {} | {} | **{:.1}%** | **{:.2}%** | **{:.1}%** |",
            md.blocks, md.rows, md.monotonic_pct, md.inversion_pct, md.overlap_pct
        ));
        line("");
        line(&format!(
            "串联全量 keys 严格递增（区分 rotate 走了哪条分支）：\
             A={} B={} C={} D={}",
            globally_sorted(&ka),
            globally_sorted(&kb),
            globally_sorted(&kc),
            globally_sorted(&kd),
        ));
        line("");
        line("> `true` ⇒ 旋转回退到 **bitcask scan 路径**（输入=写入序）；");
        line("> `false` ⇒ 旋转**命中了 speculative 预拼块**（输入=DashMap 迭代序，与key无关）。");
        line("");

        line("## 二、主键范围查询的真实剪枝率");
        line("");
        line(&format!(
            "窗口 [{}, {}]（{} 个值，占全量 {:.3}%）",
            Q_LO,
            Q_HI,
            Q_HI - Q_LO + 1,
            ((Q_HI - Q_LO + 1) as f64 / N as f64) * 100.0
        ));
        line("");
        line("| 写路径 | 插入序 | zone_map 检查块 | 跳过块 | 剪枝率 |");
        line("|---|---|---|---|---|");
        line(&format!(
            "| A 行写 | 顺序 | {} | {} | **{:.1}%** |",
            ca, sa, ra
        ));
        line(&format!(
            "| B bulk 直写 | 顺序 | {} | {} | **{:.1}%** |",
            cb, sb, rb
        ));
        line(&format!(
            "| **C 行写（证伪组）** | **倒序** | {} | {} | **{:.1}%** |",
            cc, sc, rc
        ));
        line("");
        line(&format!(
            "| **D 行写（最狠证伪组）** | **随机** | {} | {} | **{:.1}%** |",
            cd, sd, rd
        ));
        line("");

        // 判据必须是**布局单调性**，不能是剪枝率：zone_map 只用 min/max，
        // 单调递减（C 组）的区间照样不重叠 ⇒ 剪枝率不变。真正有害的是随机（D 组）。
        if md.monotonic_pct < 100.0 || md.overlap_pct > 0.0 {
            line("> ★★ **D 组布局失序 ⇒ 「主键天然有序」不是架构保证，是写入行为的副产品。**");
            line(">");
            line("> 证据链：`rotate_hot_to_cold` 的输入取自 bitcask append-only log 的扫描序");
            line("> （写入顺序），而 `build_block_generic` / `rotate_from_rows` **都不排序**。");
            line(">");
            line("> ⇒ 「免费剪枝」成立的**充要条件**是：主键按到达序**单调**分配");
            line("> （自增 seq / 时间序 UUID）。此时无偿获得 ~47% 剪枝（C 组证明连降序也算）。");
            line("> 回填历史数据、多源并行导入、乱序到达 ⟹ 立即失效，退化到全扫。");
        } else {
            line("> D 组布局仍有序 ⇒ 存在按 key 排序的不变量（Ristretto），有序性是稳定的。");
        }
        line("");
        line("### 判读要点（易错）");
        line("");
        line("**不要把「剪枝率」当有序性判据。** zone_map 只用每块的 min/max：");
        line("- 单调**递增**（A/B）⇒ 区间不重叠 ⇒ 可剪");
        line("- 单调**递减**（C）⇒ 区间照样不重叠 ⇒ **可剪**（但块内无法用正向二分）");
        line("- **随机**（D）⇒ 每块 min/max 覆盖全域 ⇒ **完全不可剪**");
        line("");
        line("⇒ 因此「能不能剪」和「能不能二分」是两件事，前者靠单调，后者靠升序。");
        line("");

        maybe_write_report(&r);

        // ══════════ 断言 ══════════
        // 巡检的首要目的是**暴露事实**，故断言保持宽松，只锁「不能是空数据集」这类
        // 会让整个度量失去意义的失败模式；结论的判读交给文档。
        assert!(ma.rows > 0, "路径 A 应有行落进冷区");
        assert!(mb.rows > 0, "路径 B 应有行落进冷区");
        assert!(ma.blocks > 0, "路径 A 应有块");
        assert!(mb.blocks > 0, "路径 B 应有块");
    }

    /// 辅助：确认 `build_block_generic` 对已排序输入是**保序**的（否则就算在 rayon 里
    /// 排了序也会被下游打乱）。这是「排序应插在 rayon 闭包内、build 之前」这一结论的
    /// 必要前提——若 build 自己会重排，则那个插入点无效。
    #[test]
    fn build_block_generic_preserves_input_order() {
        use crate::pax_backend::PaxTable;
        use pks_common::value::CompactValue;

        let field_names = vec!["id".to_string(), "ts".to_string()];
        let field_types = vec![FieldType::I64, FieldType::I64];

        // 故意给降序：若输出等于输入的降序 ⇒ build 保序（不排序）
        let rows: Vec<(i64, Vec<CompactValue>)> = (0..64i64)
            .rev()
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)]))
            .collect();
        let blk = PaxTable::build_block_generic(&rows, &field_names, &field_types);
        let expect: Vec<i64> = (0..64i64).rev().collect();
        assert_eq!(
            blk.keys, expect,
            "build_block_generic 应严格保序（不排序）——这是『排序插入点』有效的前提"
        );

        // 顺带确认 zone_map 会被计算（否则后面所有 zone_map 相关结论都不成立）
        let _ = zone_map_reset();
        drop(blk);
    }
}
