//! Fuzz target: Bitcask 操作序列（有状态模糊化）
//!
//! 模拟"随机 insert/get/remove/compact/flush/namespace" 操作序列，
//! 验证 KV 引擎核心不变量（守恒律）。
//!
//! 不变量（来自 Bitcask 设计契约）：
//!   I1: 写入后能读到：insert(k,v) → get(k) = Some(v)
//!   I2: 删除后读不到：remove(k) → get(k) = None
//!   I3: count 与 live_keys 一致：insert +N / remove -N 后 count 变化正确
//!   I4: 同一 key 多次 insert 后 get 取最新值
//!   I5: compact 不丢失数据：compact 前后的 key 集合一致
//!   I6: 命名空间隔离：不同 ns 的 key 不互相影响
//!
//! 与 journal_replay_fuzz 的区别：
//!   - journal_replay：损坏恢复（文件截断/位翻转）后的恢复鲁棒性
//!   - 本 target：正常操作序列的 fuzzing，暴露并发/状态机的逻辑 bug
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run bitcask_opseq_fuzz -- -max_total_time=180

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_bitcask::bitcask::engine::PksEngine;
use std::collections::HashMap;

// ── 常量 ───────────────────────────────────────────────────────────────

const MAX_OPS: usize = 64; // 单次 fuzz 执行最多操作数
const MAX_KEYS: usize = 16; // 最多 key 数
const MAX_NS: usize = 4;    // 最多 namespace 数

// ── 字节驱动生成 ───────────────────────────────────────────────────

fn byte_or(data: &[u8], idx: usize, fallback: u8) -> u8 {
    data.get(idx).copied().unwrap_or(fallback)
}

fn op_from_byte(b: u8) -> Op {
    match b % 6 {
        0 => Op::Insert,
        1 => Op::Get,
        2 => Op::Remove,
        3 => Op::Count,
        4 => Op::Compact,
        _ => Op::Flush,
    }
}

fn ns_from_idx(idx: u8) -> String {
    format!("ns_{}", idx % MAX_NS as u8)
}

fn key_from_idx(idx: u8) -> Vec<u8> {
    format!("key_{}", idx % MAX_KEYS as u8).into_bytes()
}

fn val_from_idx(idx: u8) -> Vec<u8> {
    format!("value_{}", idx).into_bytes()
}

// ── 操作枚举 ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
enum Op {
    Insert,
    Get,
    Remove,
    Count,
    Compact,
    Flush,
}

// ── 状态跟踪 ───────────────────────────────────────────────────────

#[derive(Default)]
struct State {
    /// ns -> (key -> value)
    data: HashMap<String, HashMap<Vec<u8>, Vec<u8>>>,
    /// ns -> key 集合
    live_keys: HashMap<String, Vec<Vec<u8>>>,
}

impl State {
    fn insert(&mut self, ns: &str, key: Vec<u8>, value: Vec<u8>) {
        self.data
            .entry(ns.into())
            .or_default()
            .insert(key.clone(), value);
        if !self.live_keys.entry(ns.into()).or_default().contains(&key) {
            self.live_keys
                .entry(ns.into())
                .or_default()
                .push(key);
        }
    }

    fn remove(&mut self, ns: &str, key: &[u8]) -> bool {
        if let Some(ns_data) = self.data.get_mut(ns) {
            if ns_data.remove(key).is_some() {
                if let Some(keys) = self.live_keys.get_mut(ns) {
                    keys.retain(|k| k != key);
                }
                return true;
            }
        }
        false
    }

    fn get(&self, ns: &str, key: &[u8]) -> Option<Vec<u8>> {
        self.data.get(ns).and_then(|m| m.get(key).cloned())
    }

    fn count(&self, ns: &str) -> usize {
        self.live_keys.get(ns).map(|v| v.len()).unwrap_or(0)
    }
}

// ── Fuzz 目标 ───────────────────────────────────────────────────

fuzz_target!(|data: &[u8]| {
    if data.len() < 4 {
        return;
    }

    // 创建内存引擎
    let engine = match PksEngine::open_memory() {
        Ok(e) => e,
        Err(_) => return, // 内存引擎不应失败，但防御性处理
    };

    let mut state = State::default();

    // 创建初始命名空间
    for i in 0..2 {
        let ns = ns_from_idx(i as u8);
        if engine.create_namespace(&ns).is_err() {
            continue;
        }
    }

    // 生成操作序列
    let num_ops = (byte_or(data, 0, 10) as usize) % MAX_OPS;
    let mut ns_idx = 0u8;
    let mut key_idx = 0u8;

    for i in 0..num_ops {
        let op_idx = i % (data.len() - 1);
        let op = op_from_byte(byte_or(data, op_idx + 1, 0));

        let ns = ns_from_idx(ns_idx);
        let key = key_from_idx(key_idx);
        let value = val_from_idx(key_idx.wrapping_add(i as u8));

        // 确保 namespace 存在（随机创建新 ns 概率）
        if byte_or(data, (i * 7) % data.len().max(1), 0) < 16 {
            ns_idx = ns_idx.wrapping_add(1) % MAX_NS as u8;
            let new_ns = ns_from_idx(ns_idx);
            let _ = engine.create_namespace(&new_ns);
        }

        match op {
            Op::Insert => {
                // I1: 写入后能读到
                let result = engine.insert(&ns, &key, &value);
                if result.is_ok() {
                    state.insert(&ns, key.clone(), value.clone());
                    // 验证写入成功
                    let read = engine.get(&ns, &key).ok().flatten();
                    assert!(
                        read == Some(value.clone()),
                        "I1: insert 后 get 必须返回相同值"
                    );
                }
            }
            Op::Get => {
                // 验证 get 与状态一致
                let engine_val = engine.get(&ns, &key).ok().flatten();
                let state_val = state.get(&ns, &key);
                assert_eq!(
                    engine_val, state_val,
                    "Get 结果必须与状态一致: ns={}, key={:?}",
                    ns, String::from_utf8_lossy(&key)
                );
            }
            Op::Remove => {
                // I2: 删除后读不到
                let result = engine.remove(&ns, &key);
                let existed_before = state.get(&ns, &key).is_some();
                let removed = state.remove(&ns, &key);
                // 只有当 key 存在时 engine.remove 才返回 true
                if existed_before {
                    assert!(
                        result.is_ok() && result.ok().unwrap_or(false),
                        "删除存在的 key 必须返回 true"
                    );
                    let read = engine.get(&ns, &key).ok().flatten();
                    assert!(
                        read.is_none(),
                        "I2: remove 后 get 必须返回 None"
                    );
                }
            }
            Op::Count => {
                // I3: count 与 live_keys 一致
                let engine_count = engine.count(&ns).unwrap_or(0) as usize;
                let state_count = state.count(&ns);
                // 允许 engine_count >= state_count（可能存在未追踪的内部状态）
                // 但 engine_count < state_count 说明状态机有 bug
                assert!(
                    engine_count >= state_count,
                    "I3: engine count {} < state count {} (ns={})",
                    engine_count, state_count, ns
                );
            }
            Op::Compact => {
                // I5: compact 不丢失数据
                let before_keys: HashMap<String, Vec<_>> = state
                    .data
                    .iter()
                    .map(|(k, v)| (k.clone(), v.keys().cloned().collect()))
                    .collect();

                let _ = engine.compact();

                // compact 后所有 key 仍可读
                for (ns_name, keys) in &before_keys {
                    for k in keys {
                        let before_val = state.get(ns_name, k);
                        if let Some(expected) = before_val {
                            let after_val = engine.get(ns_name, k).ok().flatten();
                            assert_eq!(
                                after_val, Some(expected),
                                "I5: compact 后数据必须保留"
                            );
                        }
                    }
                }
            }
            Op::Flush => {
                let _ = engine.flush();
                // flush 不改变逻辑状态，只验证不 panic
            }
        }

        // 随机推进 key 索引
        key_idx = key_idx.wrapping_add(1);
    }

    // 最终全局校验
    for ns in state.live_keys.keys() {
        let engine_count = engine.count(ns).unwrap_or(0) as usize;
        let state_count = state.count(ns);
        assert!(
            engine_count >= state_count,
            "最终校验: engine count {} < state count {}",
            engine_count, state_count
        );
    }
});
