use super::NamespaceRuntime;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;

pub(crate) enum FidxMsg {
    Insert(Vec<u8>, u64),
    Replace(u64, Vec<u8>, u64),
    Delete(u64),
    Shutdown,
}

pub(crate) fn start_fidx_worker(
    namespaces: Arc<RwLock<HashMap<u16, Arc<NamespaceRuntime>>>>,
) -> (SyncSender<(u16, FidxMsg)>, std::thread::JoinHandle<()>) {
    let (sender, receiver) = mpsc::sync_channel::<(u16, FidxMsg)>(8192);
    let handle = std::thread::spawn(move || {
        let mut batch: Vec<(u16, FidxMsg)> = Vec::with_capacity(256);
        while let Ok(msg) = receiver.recv() {
            batch.push(msg);
            while batch.len() < batch.capacity() {
                match receiver.try_recv() {
                    Ok(msg) => batch.push(msg),
                    Err(_) => break,
                }
            }
            for (ns_id, msg) in batch.drain(..) {
                let ns_map = namespaces.read();
                if let Some(ns) = ns_map.get(&ns_id) {
                    match msg {
                        FidxMsg::Insert(val, offset) => {
                            ns.field_indexes.write().insert_record(&val, offset);
                        }
                        FidxMsg::Replace(old_off, val, new_off) => {
                            let mut fidx = ns.field_indexes.write();
                            fidx.remove_by_ptr(old_off);
                            fidx.insert_record(&val, new_off);
                        }
                        FidxMsg::Delete(old_off) => {
                            ns.field_indexes.write().remove_by_ptr(old_off);
                        }
                        FidxMsg::Shutdown => return,
                    }
                }
            }
        }
    });
    (sender, handle)
}
