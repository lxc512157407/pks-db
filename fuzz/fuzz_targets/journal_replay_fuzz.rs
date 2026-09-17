//! Fuzz target: Journal 崩溃恢复回放（有状态序列 Fuzz）
//!
//! 模拟"写入 → 掉电/损坏 → 重放"的恢复路径：
//!   输入字节 → 解码为 (payload 序列 + 损坏动作)，用 `encode_frame` 写出合法 journal 文件，
//!   随机施加 **尾部截断**（写一半断电）或 **单字节位翻转**（介质损坏），
//!   再走真实的 `Journal::open + recovery_scan` 断言不变量。
//!
//! 不变量（全部来自恢复语义契约，非镜像实现）：
//!   I1 无损坏：重放序列 == 写入序列（逐字节、帧数相等）
//!   I2 尾部截断：重放是写入序列的**严格前缀**（断电未提交的帧可以丢，已提交的绝不丢/不坏）
//!   I3 单字节损坏：recovery_scan 要么返回 Err（IO 层），要么返回某个前缀且**绝不 panic/hang/OOM**
//!   I4 重复打开：同一文件连续两次 recovery_scan 结果一致（恢复幂等）
//!
//! 与既有测试的分工：
//!   - journal_replay_proptest（pks-bitcask/tests/）：无损坏路径的跨生命周期重放
//!   - 本 target：**损坏/断电注入**下的恢复鲁棒性（proptest 随机策略很难系统性
//!     枚举"帧头/帧尾/CRC/长度域各位置的单字节翻转 × 截断到任意偏移"这种边界）
//!
//!   cargo +nightly fuzz run journal_replay_fuzz -- -max_total_time=180

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_bitcask::bitcask::format::encode_frame;
use pks_bitcask::bitcask::journal::{Journal, SyncPolicy};

/// 单个 payload 上限：保持 exec 高吞吐，覆盖语义不靠巨型帧
const MAX_PAYLOAD: usize = 64;
/// 最多帧数：一次执行 = 一条完整"写入→断电→恢复"时间线
const MAX_FRAMES: usize = 16;

/// 输入布局（字节流驱动的时间线生成器）：
///   [0]       动作选择：0=无损坏 1=尾部截断 2..=255=位翻转（值%file_len 定位）
///   [1]       截断保留长度低 8 位（与文件长度取模合成保留量）
///   [2..]     每 (1+MAX_PAYLOAD) 字节一帧：首字节 = payload 长度，后随 payload 内容
struct Timeline {
    payloads: Vec<Vec<u8>>,
    action: u8,
    truncate_keep: usize,
}

fn build_timeline(data: &[u8]) -> Timeline {
    let action = data.first().copied().unwrap_or(0);
    let truncate_keep = data.get(1).copied().unwrap_or(0) as usize;
    let mut payloads = Vec::new();
    let mut i = 2usize;
    while i < data.len() && payloads.len() < MAX_FRAMES {
        let len = (data[i] as usize) % (MAX_PAYLOAD + 1);
        let end = (i + 1 + len).min(data.len());
        payloads.push(data[i + 1..end].to_vec());
        i += 1 + MAX_PAYLOAD;
    }
    Timeline {
        payloads,
        action,
        truncate_keep,
    }
}

/// 落盘一个合法 journal 文件（走产品 encode_frame，非镜像实现）
fn write_journal(
    dir: &std::path::Path,
    payloads: &[Vec<u8>],
) -> std::io::Result<std::path::PathBuf> {
    let path = dir.join("fuzz.journal");
    let mut buf = Vec::new();
    for p in payloads {
        encode_frame(&mut buf, p)?;
    }
    std::fs::write(&path, &buf)?;
    Ok(path)
}

fn recover(path: &std::path::Path) -> std::io::Result<Vec<Vec<u8>>> {
    let journal = Journal::open(path, SyncPolicy::OnFlush)?;
    let recovered = journal.recovery_scan()?;
    Ok(recovered.into_iter().map(|(payload, _)| payload).collect())
}

/// recovered 必须是 written 的严格前缀（逐字节）
fn assert_prefix(recovered: &[Vec<u8>], written: &[Vec<u8>]) {
    assert!(
        recovered.len() <= written.len(),
        "重放帧数 {} > 写入 {}",
        recovered.len(),
        written.len()
    );
    for (i, (got, expect)) in recovered.iter().zip(written.iter()).enumerate() {
        assert_eq!(
            got, expect,
            "第 {} 帧 payload 漂移（恢复语义：已提交帧绝不坏）",
            i
        );
    }
}

fuzz_target!(|data: &[u8]| {
    // 帧太少的输入没有时间线可谈；libFuzzer 拿初始空 corpus 会从字典自然长出来
    if data.len() < 4 {
        return;
    }
    let tl = build_timeline(data);
    let dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(_) => return,
    };
    let path = match write_journal(dir.path(), &tl.payloads) {
        Ok(p) => p,
        Err(_) => return,
    };
    let written = std::fs::read(&path).expect("刚写的文件必可读");

    match tl.action % 3 {
        // ── I1/I4：无损坏，重放 == 写入，且幂等 ──
        0 => {
            let r1 = recover(&path).expect("合法文件重放不应失败");
            assert_eq!(r1.len(), tl.payloads.len(), "合法文件丢帧");
            for (i, (got, expect)) in r1.iter().zip(tl.payloads.iter()).enumerate() {
                assert_eq!(got, expect, "第 {} 帧漂移", i);
            }
            let r2 = recover(&path).expect("二次打开不应失败");
            assert_eq!(r1, r2, "恢复不幂等");
        }
        // ── I2：尾部截断（写一半断电）→ 重放必须是严格前缀 ──
        1 => {
            let keep = if written.is_empty() {
                0
            } else {
                (tl.truncate_keep % written.len()).max(1)
            };
            let truncated = &written[..keep];
            std::fs::write(&path, truncated).expect("截断重写");
            // 截断文件恢复：合法返回 → 前缀不变量；Err → 语义允许（半截帧）
            if let Ok(r) = recover(&path) {
                let expected_full: Vec<Vec<u8>> = tl.payloads.clone();
                assert_prefix(&r, &expected_full);
            }
        }
        // ── I3：单字节位翻转（介质损坏）→ 不 panic/hang/OOM，Err 或前缀皆可 ──
        _ => {
            if written.is_empty() {
                return;
            }
            let pos = (tl.action as usize * 31 + tl.truncate_keep) % written.len();
            let mut corrupted = written.clone();
            corrupted[pos] ^= 0x01; // 最小翻转：单比特，模拟最难的静默损坏
            std::fs::write(&path, &corrupted).expect("损坏重写");
            if let Ok(r) = recover(&path) {
                let expected_full: Vec<Vec<u8>> = tl.payloads.clone();
                assert_prefix(&r, &expected_full);
            }
        }
    }
});
