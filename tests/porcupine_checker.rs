//! 内联 porcupine 式线性一致性检测器（plan41 谱系 #15 真实现，共享模块）
//!
//! 算法：Wing & Gong（1988）区间回溯搜索——与 Jepsen 生态 porcupine（Go）
//! 同源，按"stateright 先例"（外部工具离线/环境风险 → 仓内零依赖等价实现）
//! 内联到 tests/。判定对象是**完整历史**（所有操作已返回）：
//! 每个操作 o 占据区间 [call(o), ret(o)]，存在一种全序安排（线性化点落在
//! 各自区间内）使顺序模型重放复现观察到的输出 ⇔ 可线性化。
//!
//! 实时序（real-time order）：ret(a) ≤ call(b) ⇒ a 必须排 b 前——已返回的
//! 操作对后发起的操作构成硬约束，"读不到已返回的写"类撕裂由它抓住。
//!
//! 记忆化：失败子树按 (状态指纹, 已线性化位图) 缓存，等价状态短路；小历史
//! （≤ 60 op）毫秒级出结论。另设展开预算，超限返回 Unknown——不能判定的
//! 历史不假装判定（比 porcupine 少了 goroutine 并行搜索，规模上限换确定性）。

use std::collections::{BTreeMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::Instant;

/// 展开预算：超限返回 Unknown。2M 次展开在本机 ~秒级，测试友好。
const MAX_EXPANSIONS: u64 = 2_000_000;

/// 支持的历史规模上限（位图 u64）。
const MAX_HISTORY: usize = 60;

// ── KV 寄存器模型（顺序规范）────────────────────────────────────────

/// 多 key KV：DSQP 点操作的顺序语义。行存在性即 key 存在性。
#[derive(Clone, Debug, PartialEq)]
pub struct KvModel {
    /// BTreeMap 保证指纹与迭代序确定（HashMap 序不定会毒化记忆化）。
    pub map: BTreeMap<i64, i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum KvOp {
    /// 点读：Select filters{id=k}。输出 = 行值或不存在。
    Read { key: i64 },
    /// 单行插入：Insert。输出 = 成功 / 主键冲突。
    Insert { key: i64, val: i64 },
    /// 原子批量插入：一次 execute 的多行 data；任一键已存在 → 整批拒绝。
    InsertBatch { rows: Vec<(i64, i64)> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum KvOut {
    Value(i64),
    NotFound,
    Ok,
    DuplicateKey,
}

impl KvModel {
    pub fn new() -> Self {
        KvModel { map: BTreeMap::new() }
    }

    /// 顺序语义：在状态上应用 op，返回 (新状态, 期望输出)。纯函数。
    pub fn apply(&self, op: &KvOp) -> (KvModel, KvOut) {
        let mut s = self.clone();
        match op {
            KvOp::Read { key } => {
                let val = s.map.get(key).copied();
                let out = match val {
                    Some(v) => KvOut::Value(v),
                    None => KvOut::NotFound,
                };
                (s, out)
            }
            KvOp::Insert { key, val } => {
                if s.map.contains_key(key) {
                    (s, KvOut::DuplicateKey)
                } else {
                    s.map.insert(*key, *val);
                    (s, KvOut::Ok)
                }
            }
            KvOp::InsertBatch { rows } => {
                if rows.iter().any(|(k, _)| s.map.contains_key(k)) {
                    (s, KvOut::DuplicateKey)
                } else {
                    for (k, v) in rows {
                        s.map.insert(*k, *v);
                    }
                    (s, KvOut::Ok)
                }
            }
        }
    }

    /// 状态指纹（记忆化键的一半）：确定序序列化。
    fn fingerprint(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (k, v) in &self.map {
            k.hash(&mut h);
            v.hash(&mut h);
        }
        h.finish()
    }
}

// ── 历史 ────────────────────────────────────────────────────────────

/// 判定用历史条目：区间为相对公共 t0 的纳秒（跨线程可比）。
#[derive(Clone, Debug)]
pub struct Entry {
    pub client: usize,
    pub call: u64,
    pub ret: u64,
    pub input: KvOp,
    pub output: KvOut,
}

/// 判定结论。Unknown ≠ 通过：预算耗尽时如实上报，调用方决定兜底策略。
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Linearizable,
    NotLinearizable(String),
    Unknown,
}

/// 真并发历史采集器：多线程各自录 op，join 后合并成待检历史。
#[derive(Clone)]
pub struct Recorder {
    inner: std::sync::Arc<std::sync::Mutex<Vec<(usize, Instant, Instant, KvOp, KvOut)>>>,
    t0: Instant,
}

impl Recorder {
    pub fn new() -> Self {
        Recorder {
            inner: std::sync::Arc::new(
                std::sync::Mutex::new(Vec::new()),
            ),
            t0: Instant::now(),
        }
    }

    /// 记录一次已执行的 op（start/end 由调用方在 execute 前后取样）。
    pub fn push(&self, client: usize, start: Instant, end: Instant, input: KvOp, output: KvOut) {
        self.inner.lock().expect("mutex poisoned").push((client, start, end, input, output));
    }

    /// 合并为判定用历史（时间归一到 t0 纳秒，按 call 升序稳定排序）。
    pub fn snapshot(&self) -> Vec<Entry> {
        let guard = self.inner.lock().expect("mutex poisoned");
        let mut v: Vec<Entry> = guard
            .iter()
            .map(|(c, s, e, i, o)| Entry {
                client: *c,
                call: s.saturating_duration_since(self.t0).as_nanos() as u64,
                ret: e.saturating_duration_since(self.t0).as_nanos() as u64,
                input: i.clone(),
                output: o.clone(),
            })
            .collect();
        v.sort_by_key(|e| (e.call, e.ret));
        v
    }
}

// ── Wing-Gong 区间回溯 ──────────────────────────────────────────────

/// 入口：判定历史是否可线性化。n ≤ MAX_HISTORY，否则直接 Unknown。
pub fn check(entries: &[Entry]) -> Verdict {
    let n = entries.len();
    if n == 0 {
        return Verdict::Linearizable;
    }
    if n > MAX_HISTORY {
        return Verdict::Unknown;
    }
    // 每个op的实时序前驱数：ret(a) ≤ call(o) 的 a 个数 → "可被线性化"需前驱全落定。
    let preds: Vec<u64> = entries
        .iter()
        .map(|o| {
            entries
                .iter()
                .enumerate()
                .filter(|(_, a)| a.ret <= o.call)
                .map(|(i, _)| i as u64)
                .fold(0u64, |m, i| m | (1 << i))
        })
        .collect();

    let mut budget = MAX_EXPANSIONS;
    let mut seen_fail: HashSet<(u64, u64)> = HashSet::new();
    match search(entries, &preds, KvModel::new(), 0, &mut seen_fail, &mut budget) {
        Some(true) => Verdict::Linearizable,
        Some(false) => Verdict::NotLinearizable(format!(
            "无合法线性化安排（{} op；前驱约束见历史）",
            n
        )),
        None => Verdict::Unknown,
    }
}

/// 回溯一步：state=当前模型状态，done=已线性化位图。
/// 返回 Some(true)=找到线性化；Some(false)=此子树确定不可行；None=预算尽。
fn search(
    entries: &[Entry],
    preds: &[u64],
    state: KvModel,
    done: u64,
    seen_fail: &mut HashSet<(u64, u64)>,
    budget: &mut u64,
) -> Option<bool> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;

    let n = entries.len() as u64;
    if done == (1u64 << n) - 1 {
        return Some(true); // 全部线性化成功
    }
    let key = (state.fingerprint(), done);
    if seen_fail.contains(&key) {
        return Some(false); // 等价子树已证不可行
    }

    for i in 0..n {
        let bit = 1u64 << i;
        if done & bit != 0 {
            continue;
        }
        // 实时序门槛：o 的实时序前驱必须全部已线性化。
        if (done & preds[i as usize]) != preds[i as usize] {
            continue;
        }
        let (next, expect) = state.apply(&entries[i as usize].input);
        if expect != entries[i as usize].output {
            continue; // 该安排下输出对不上，换下一个 op
        }
        match search(entries, preds, next, done | bit, seen_fail, budget) {
            Some(true) => return Some(true),
            Some(false) => continue,
            None => return None, // 预算尽，向上如实传播
        }
    }
    seen_fail.insert(key);
    Some(false)
}
