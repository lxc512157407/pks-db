#![no_main]
//! RESP2 协议解析器 fuzz：畸形 / 截断 / 超长网络输入下不得 panic、不得死循环。
//!
//! 驱动 `RespReadBuf::feed_bytes`（`#[cfg(fuzzing)]` 专用入口，cargo-fuzz 对
//! 整张依赖图设置 `--cfg fuzzing`）+ `take_command` 同步解析循环——与生产
//! 路径（read_commands 网络补货 → take_command 消费）共享同一 parse_command
//! 核心。crate 内常驻回归版本见 pks-resp codec.rs `tests::feed_bytes_*`。
//!
//! 属性：任意字节序列下（含协议错误、整数溢出长度头、负 bulk 长度、缺 CRLF、
//! 超长 inline 行），解析器要么产出命令、要么安静终止；绝不 panic / OOB / 挂死。

use libfuzzer_sys::fuzz_target;
use pks_resp::RespReadBuf;

fuzz_target!(|data: &[u8]| {
    let mut rb = RespReadBuf::new();
    rb.feed_bytes(data);
    // 解析循环必须终止：每条命令消费 ≥2 字节且输入有限，guard 防回归性死循环。
    let mut guard = 0usize;
    while let Some(_cmd) = rb.take_command() {
        guard += 1;
        assert!(guard < 100_000, "take_command loop failed to terminate");
    }
});
