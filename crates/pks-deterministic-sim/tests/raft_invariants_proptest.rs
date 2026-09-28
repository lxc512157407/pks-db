// 属性测试：Raft 参考模型在「随机场景参数空间」内必须满足 TLA+ 形式化证明的同款安全不变量。
//
// 背景：docs/formal-verification/*.tla 用 TLC 证明 Raft 的 Safety（ElectionSafety /
// StateMachineSafety / LogMatching / term-commit 等）对「全部可达状态」成立。形式化是
// 穷举式的、最强的保证；但它是离线的、针对规约而非这份参考实现。本文件用 proptest 在
// 巨大的「节点数 × 故障概率 × 种子 × tick 数」空间里做经验取证——一旦有人改坏参考实现的
// 选举/提交/崩溃恢复逻辑，线性一致或提交不变量会在随机参数下立刻塌方，从而把「形式化保证」
// 持续钉在代码上。两者互补：形式化证性质，属性测试防性质实现被改坏。
//
// 运行：
//   cargo test -p pks-deterministic-sim --test raft_invariants_proptest
// Miri 取证（CI 亦跑，见 .github/workflows/miri.yml）：
//   cargo +nightly miri test -p pks-deterministic-sim miri_smoke_raft

use pks_deterministic_sim::raft::{RaftScenarioConfig, RaftSimulator};
use pks_deterministic_sim::LinearizabilityChecker;

use proptest::prelude::*;

/// 随机化 RaftScenarioConfig：全部用整数策略生成，避免浮点 Strategy API 差异。
/// 概率类字段以「百分点整数」生成后除 100.0，保证与 f64 字段语义一致。
fn arb_config() -> impl Strategy<Value = RaftScenarioConfig> {
    (
        3u64..=7,       // nodes
        4usize..=16,    // num_client_ops
        80usize..=360,  // ticks
        any::<u64>(),   // seed（全 u64 空间，复现友好）
        3u64..=12,      // election_timeout
        1u64..=6,       // fresh_ticks
        0u64..=18,      // partition_prob * 100
        1u64..=5,       // partition_steps
        0u64..=10,      // crash_prob * 100
        5u64..=45,      // recover_prob * 100
    )
        .prop_map(
            |(
                nodes,
                num_client_ops,
                ticks,
                seed,
                election_timeout,
                fresh_ticks,
                p_part,
                partition_steps,
                p_crash,
                p_recov,
            )| RaftScenarioConfig {
                nodes,
                num_client_ops,
                ticks,
                seed,
                election_timeout,
                fresh_ticks,
                partition_prob: p_part as f64 / 100.0,
                partition_steps,
                crash_prob: p_crash as f64 / 100.0,
                recover_prob: p_recov as f64 / 100.0,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// 主性质：成功客户端操作构成的历史必然线性一致（StateMachineSafety + 整体协议正确）。
    /// 同时钉住两条可观测安全不变量：任何已提交都意味着曾选出 Leader、且经历过 >=1 的任期。
    #[test]
    fn raft_reference_model_linearizable_and_safe(cfg in arb_config()) {
        let result = RaftSimulator::run_raft_scenario(&cfg);

        // (1) 线性一致：所有 ok 的客户端操作存在一个合法线性化点序（Wing & Gong 检查器）。
        prop_assert!(
            LinearizabilityChecker::check(&result.history),
            "Raft 参考模型在 {:?} 下历史非线性一致（StateMachineSafety 被破坏）",
            cfg
        );

        // (2) 提交安全：commit_index 推进必须以「选出过 Leader」为前提。
        prop_assert!(
            result.max_commit_index == 0 || result.leader_elected,
            "commit_index>0 但从未选出 Leader（违反 Raft 提交前提，cfg={:?}）",
            cfg
        );

        // (3) 任期安全：有提交必然经历过 >=1 的任期。
        prop_assert!(
            result.max_commit_index == 0 || result.max_term >= 1,
            "commit_index>0 但 max_term==0（cfg={:?}）",
            cfg
        );
    }
}

/// Miri 取证用的极简烟囱测试：单个默认场景，断言线性一致。
/// CI 的 miri.yml 只跑这一个函数（控制 Miri 解释执行的开销），其余属性测试在普通
/// cargo test 下跑。名字含 `miri_smoke_raft` 便于 `cargo miri test ... miri_smoke_raft` 精确选中。
#[test]
fn miri_smoke_raft() {
    let cfg = RaftScenarioConfig {
        nodes: 5,
        num_client_ops: 12,
        ticks: 300,
        seed: 7,
        election_timeout: 5,
        fresh_ticks: 3,
        partition_prob: 0.10,
        partition_steps: 3,
        crash_prob: 0.02,
        recover_prob: 0.20,
    };
    let result = RaftSimulator::run_raft_scenario(&cfg);
    assert!(
        LinearizabilityChecker::check(&result.history),
        "Miri 烟囱：5 节点默认场景历史非线性一致"
    );
    assert!(result.max_commit_index == 0 || result.leader_elected);
}
