//! 端到端确定性仿真测试：跨大量种子验证线性一致性 + 快照回归演示。
//!
//! 这是"天花板差距 #1"的可执行防线：用 FoundationDB 式单进程多节点仿真，
//! 在分区/恢复混合负载下证明——所有被确认的写都持久、history 必然线性化。
//!
//! 运行：
//!   cargo test -p pks-deterministic-sim --test deterministic_sim_test

use pks_deterministic_sim::{
    render_trace, LinearizabilityChecker, ScenarioConfig, Simulator,
};

/// 跨 N 个种子：每个 scenario 的 history 都应是线性化的。
///
/// 这是真正的随机化压力测试——分区时机、负载类型、时序全由种子驱动，
/// 复现了 FoundationDB "跑百万次崩溃-恢复组合"的方法论（此处规模受控）。
#[test]
fn all_seeds_linearizable() {
    let mut failures = Vec::new();
    for seed in 0..256u64 {
        let cfg = ScenarioConfig {
            seed,
            num_ops: 12,
            partition_prob: 0.25,
            ..Default::default()
        };
        let history = Simulator::run_scenario(&cfg);
        let ok = LinearizabilityChecker::check(&history);
        if !ok {
            failures.push((seed, render_trace(&history)));
        }
    }
    assert!(
        failures.is_empty(),
        "非线性的种子数 = {}；示例：\n{:?}",
        failures.len(),
        failures.iter().take(3).collect::<Vec<_>>()
    );
}

/// 确定性复现：同种子两次跑必须逐字节相同。
#[test]
fn scenario_is_deterministic() {
    let cfg = ScenarioConfig {
        seed: 0xCAFE,
        num_ops: 14,
        ..Default::default()
    };
    let a = Simulator::run_scenario(&cfg);
    let b = Simulator::run_scenario(&cfg);
    assert_eq!(render_trace(&a), render_trace(&b), "同种子必须可复现");
}

/// "被确认的写不丢失"：每个成功的写版本，都 <= 任何其后的成功读所返回版本。
#[test]
fn acknowledged_writes_never_lost() {
    for seed in 0..256u64 {
        let cfg = ScenarioConfig {
            seed,
            num_ops: 12,
            ..Default::default()
        };
        let history = Simulator::run_scenario(&cfg);
        // 按时间顺序扫描：维护"所见最大版本"，读返回版本不得回退。
        let mut max_seen: i64 = -1;
        let mut ordered = history.clone();
        ordered.sort_by_key(|o| (o.start.0, o.end.0, o.id));
        for op in ordered {
            if !op.ok {
                continue;
            }
            if let Some(v) = op.version {
                let v = v as i64;
                assert!(
                    v >= max_seen,
                    "seed {seed}: 读/写返回版本回退（v={v} < max_seen={max_seen}），被确认的写疑似丢失"
                );
                max_seen = max_seen.max(v);
            }
        }
    }
}

/// 快照回归演示（P1 差距：insta 长尾回归 —— 此处破零）。
///
/// 固定种子 → 轨迹稳定；若协议改动导致可观察行为变化，insta 会标红 diff，
/// 把"手维护断言"升级为"快照审核"。首次运行生成 .snap，后续作为回归基线。
#[test]
fn trace_snapshot_is_stable() {
    let cfg = ScenarioConfig {
        seed: 42,
        num_ops: 12,
        partition_prob: 0.2,
        ..Default::default()
    };
    let history = Simulator::run_scenario(&cfg);
    let trace = render_trace(&history);
    insta::assert_snapshot!("scenario_seed42", trace);
}
