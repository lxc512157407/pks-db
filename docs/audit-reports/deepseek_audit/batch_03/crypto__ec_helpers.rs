//! EC 椭圆曲线辅助工具函数

/// H46 修复：处理奇数长度 hex 字符串，前补零对齐
pub(super) fn hex_to_bytes(hex: &str) -> Vec<u8> {
    let aligned = if !hex.len().is_multiple_of(2) {
        format!("0{}", hex)
    } else {
        hex.to_string()
    };
    (0..aligned.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&aligned[i..i + 2], 16).ok())
        .collect()
}
