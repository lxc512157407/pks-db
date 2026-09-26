use super::*;
/// 攒批窗口内尽量多收 FsyncRequest。
///
/// 在 `deadline` 之前持续以 1ms 超时 try_recv，收到即追加到 `pending`。
/// 超时继续循环；通道断开则返回。
pub(crate) fn collect_batch_in_window(
rx: &crossbeam_channel::Receiver<FsyncRequest>,
deadline: std::time::Instant,
pending: &mut Vec<FsyncRequest>,
) {
while std::time::Instant::now() < deadline {
    match rx.recv_timeout(Duration::from_millis(1)) {
        Ok(r) => pending.push(r),
        Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
    }
}
}

pub(crate) fn notify_pending_waiters<I>(drained: I, result: &io::Result<()>)
where
    I: Iterator<Item = FsyncRequest>,
{
    for req in drained {
        if let Some(done_tx) = req.done_tx {
            let r = match result {
                Ok(()) => Ok(()),
                Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
            };
            let _ = done_tx.send(r);
        }
    }
}
