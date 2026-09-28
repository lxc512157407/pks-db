use super::*;
/// owned 惰性块迭代器（见 [`LazyPaxSource::iter_blocks_owned`]）。
pub struct LazyBlockIter {
    pub(crate) src: Arc<LazyPaxSource>,
    pub(crate) next: usize,
    pub(crate) key_range: Option<(i64, i64)>,
}

impl Iterator for LazyBlockIter {
    type Item = std::io::Result<PaxBlock>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let i = self.next;
            if i >= self.src.num_blocks() {
                return None;
            }
            self.next += 1;
            match self.src.read_block(i, self.key_range) {
                Ok(Some(b)) => return Some(Ok(b)),
                Ok(None) => continue,          // 剪枝跳块，看下一块
                Err(e) => return Some(Err(e)), // 真错误上抛，不静默吞
            }
        }
    }
}
