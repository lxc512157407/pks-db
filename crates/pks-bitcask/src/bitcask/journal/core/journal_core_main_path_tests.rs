//! journal_core_main_path_tests（自 core.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

#[test]
fn open_memory_append_write_pos_advances() {
    let j = Journal::open_memory().unwrap();
    let base = j.write_pos();
    let alloc = j.append(b"hello").unwrap();
    j.sync().unwrap();
    assert!(alloc.get() >= base, "offset 在写入位之后");
    assert!(j.file_size() > base, "file_size 随写入推进");
}

#[test]
fn append_batch_offsets_monotonic_and_disjoint() {
    let j = Journal::open_memory().unwrap();
    let payloads: Vec<&[u8]> = vec![b"aaaa", b"bb", b"cccccc"];
    let result = j.append_batch(&payloads).unwrap();
    assert_eq!(result.offsets.len(), 3);
    // 偏移严格递增（帧连续排布）
    for w in result.offsets.windows(2) {
        assert!(w[1].get() > w[0].get(), "偏移递增");
    }
    j.sync().unwrap();
    assert_eq!(j.append_batch(&[]).unwrap().offsets.len(), 0, "空批 no-op");
}

#[test]
fn read_back_via_reader_at_allocated_offset() {
    // append 返回的 offset = payload 起始（不含帧头）——read_at（mmap 读路径）读回原文
    let j = Journal::open_memory().unwrap();
    let payload = b"PAYLOAD-12345";
    let alloc = j.append(payload).unwrap();
    j.sync().unwrap();
    let data = j.read_at(alloc.get(), payload.len()).expect("读回");
    assert_eq!(data, payload, "offset+len 精确读回原文");
}

#[test]
fn append_many_sequential_offsets_no_overlap() {
    let j = Journal::open_memory().unwrap();
    let mut prev_end = 0u64;
    for i in 0..10u64 {
        let payload = format!("row-{i}");
        let alloc = j.append(payload.as_bytes()).unwrap();
        assert!(alloc.get() >= prev_end, "偏移不回退");
        prev_end = alloc.get() + payload.len() as u64;
    }
    j.sync().unwrap();
}

#[test]
fn file_size_at_least_write_pos_after_sync() {
    let j = Journal::open_memory().unwrap();
    j.append(b"x").unwrap();
    j.sync().unwrap();
    assert!(j.file_size() >= j.write_pos(), "落盘后 file_size ≥ write_pos");
}

#[test]
fn path_accessor_matches_memory_convention() {
    let j = Journal::open_memory().unwrap();
    assert!(j.path().to_string_lossy().contains("tmp-journal-"), "内存模式临时路径");
}
