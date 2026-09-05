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
