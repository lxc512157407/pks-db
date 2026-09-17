//! I4 半字节打包 buffer（每字节 2 个值，范围 -8~7）。

/// 半字节（nibble）打包 buffer：I4 专用紧凑布局（每字节 2 个值，范围 -8~7）。
#[derive(Debug, Clone)]
pub struct I4Buffer {
    pub(crate) buf: Vec<u8>,
    /// 逻辑行数（= 打包前的值个数，奇数时尾部 padding 不计入）
    pub(crate) len: usize,
}

impl I4Buffer {
    /// 从已打包字节构造（逻辑行数必须 ≤ buf.len()*2）
    pub fn from_packed(buf: Vec<u8>, len: usize) -> Self {
        debug_assert!(
            len <= buf.len() * 2,
            "I4 logical row count exceeds buffer capacity"
        );
        Self { buf, len }
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    #[inline]
    pub fn buf(&self) -> &[u8] {
        &self.buf
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod i4_buffer_tests {
    use super::*;

    #[test]
    fn len_and_buf_roundtrip() {
        let b = I4Buffer::from_packed(vec![1, 2, 3], 5);
        assert_eq!(b.len(), 5, "逻辑长度（i4 半字节打包，奇数尾部 padding 不计入）");
        assert_eq!(b.buf(), &[1, 2, 3]);
    }

    #[test]
    fn empty_buffer() {
        let b = I4Buffer::from_packed(Vec::new(), 0);
        assert_eq!(b.len(), 0);
        assert!(b.is_empty());
    }

    #[test]
    fn non_empty_flag() {
        let b = I4Buffer::from_packed(vec![0xFF], 2);
        assert!(!b.is_empty());
    }

    #[test]
    fn len_zero_but_bytes_present() {
        // len=0 但有 packed 字节：len 语义优先（i4 半字节打包可奇数个）
        let b = I4Buffer::from_packed(vec![0x12], 0);
        assert_eq!(b.len(), 0);
        assert!(b.is_empty());
    }
}
