use std::sync::mpsc::{self, SyncSender};

pub(crate) enum FidxMsg {
    Shutdown,
}

pub(crate) fn start_fidx_worker() -> (SyncSender<FidxMsg>, std::thread::JoinHandle<()>) {
    let (sender, receiver) = mpsc::sync_channel::<FidxMsg>(1);
    let handle = std::thread::spawn(move || {
        let _ = receiver.recv();
    });
    (sender, handle)
}
