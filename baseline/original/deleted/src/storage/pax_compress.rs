/// 鍒楃骇 LZ4 鍘嬬缉
///
/// 璁捐鎬濇兂锛?///   - 鍒楀瓨澶╃劧閫傚悎鍘嬬缉锛堝悓绫诲瀷鏁版嵁杩炵画瀛樺偍锛?///   - LZ4 瑙ｅ帇閫熷害 4GB/s+锛圫tarRocks/DuckDB 榛樿閫夋嫨锛?///   - 鍘嬬缉姣? 閫氬父 2-5x锛堟暣鏁板垪鏇撮珮锛孊itPacked 鍙揪 10x+锛?///   - 鑷€傚簲绛栫暐锛氬彧鍘嬬缉鏀剁泭鏄庢樉鐨勫垪锛堥槇鍊煎彲閰嶏級
///
/// 鍙傝€冿細
///   - StarRocks: LZ4 榛樿锛寊std 鍙€?///   - Apache Arrow: Dictionary + RLE + BitPacking
///   - columnar_store.rs: 宸叉湁 Encoding 鏋氫妇锛堥€昏緫琛ㄧず锛?///
/// 涓夊眰鍘嬬缉绛栫暐锛?///   Layer 1: 杞婚噺缂栫爜锛圧LE/Dictionary/BitPacked锛夆€?宸叉湁 auto_encode()
///   Layer 2: LZ4 瀛楄妭鍘嬬缉 鈥?鏈枃浠跺疄鐜?///   Layer 3: (鏈潵) zstd 楂樺帇缂╂瘮 鈥?鍐锋暟鎹?use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use std::io;

/// 鍒楃骇鍘嬬缉缁撴灉
#[derive(Debug, Clone)]
pub struct CompressedColumn {
    /// LZ4 鍘嬬缉鍚庣殑瀛楄妭
    pub data: Vec<u8>,
    /// 鍘熷琛屾暟
    pub row_count: usize,
    /// 鍘熷瀛楄妭澶у皬
    pub original_size: usize,
    /// 鍘嬬缉鍚庡瓧鑺傚ぇ灏?    pub compressed_size: usize,
    /// 鍘嬬缉姣?= original_size / compressed_size
    pub ratio: f64,
}

/// 鍘嬬缉闃堝€奸厤缃?#[derive(Clone)]
pub struct CompressConfig {
    /// 鏈€灏忓帇缂╅槇鍊硷紙瀛楄妭锛夛紝浣庝簬姝ゅ€间笉鍘嬬缉
    pub min_size: usize,
    /// 鏈€灏忓帇缂╂瘮锛屼綆浜庢鍊间繚鐣欏師濮嬫暟鎹?    pub min_ratio: f64,
    /// 鏄惁鍚敤鍘嬬缉
    pub enabled: bool,
}

impl Default for CompressConfig {
    fn default() -> Self {
        CompressConfig {
            min_size: 256,   // 256B 浠ヤ笅涓嶅帇缂?            min_ratio: 0.85, // 鍘嬬缉鍚?> 85% 鍘熷澶у皬 鈫?涓嶅€煎緱
            enabled: true,
        }
    }
}

impl CompressConfig {
    pub fn disabled() -> Self {
        CompressConfig {
            enabled: false,
            ..Self::default()
        }
    }

    /// 宓屽叆寮忚澶囷細鏇翠綆闃堝€硷紝鏇存縺杩涘帇缂?    pub fn embedded() -> Self {
        CompressConfig {
            min_size: 128,
            min_ratio: 0.9,
            enabled: true,
        }
    }
}

/// 灏?ColumnBlock 搴忓垪鍖栦负瀛楄妭锛堢敤浜庡帇缂╁墠锛?///
/// 甯冨眬锛歔tag:1][data...] 绱у噾浜岃繘鍒?///   - Null: [0x00]
///   - Int64: [0x01][8 bytes LE]
///   - Float64: [0x02][8 bytes LE]
///   - String: [0x03][len:2][bytes]
///   - Bool: [0x04][1 byte]
pub fn serialize_column(column: &ColumnBlock) -> Vec<u8> {
    let estimated_size = column.data.len() * 12; // 绮椾及
    let mut buf = Vec::with_capacity(estimated_size);

    for cv in &column.data {
        match cv {
            ColumnValue::Null => buf.push(0x00),
            ColumnValue::Int64(v) => {
                buf.push(0x01);
                buf.extend_from_slice(&v.to_le_bytes());
            }
            ColumnValue::Float64(v) => {
                buf.push(0x02);
                buf.extend_from_slice(&v.to_le_bytes());
            }
            ColumnValue::String(s) => {
                buf.push(0x03);
                let sb = s.as_bytes();
                let len = sb.len() as u16;
                buf.extend_from_slice(&len.to_le_bytes());
                buf.extend_from_slice(sb);
            }
            ColumnValue::Bool(b) => {
                buf.push(0x04);
                buf.push(if *b { 1 } else { 0 });
            }
        }
    }

    buf
}

/// LZ4 鍘嬬缉鍒楁暟鎹?///
/// 杩斿洖 None 濡傛灉鍘嬬缉涓嶅€煎緱锛堝帇缂╂瘮涓嶈揪鏍囷級
pub fn compress_column(column: &ColumnBlock, config: &CompressConfig) -> Option<CompressedColumn> {
    if !config.enabled || column.data.is_empty() {
        return None;
    }

    let raw = serialize_column(column);
    let original_size = raw.len();

    if original_size < config.min_size {
        return None;
    }

    let compressed = lz4_flex::compress(&raw);
    let compressed_size = compressed.len();
    let ratio = compressed_size as f64 / original_size as f64;

    // 鍘嬬缉姣斾笉澶熷ソ锛屼笉鍊煎緱
    if ratio > config.min_ratio {
        return None;
    }

    Some(CompressedColumn {
        data: compressed,
        row_count: column.data.len(),
        original_size,
        compressed_size,
        ratio,
    })
}

/// LZ4 瑙ｅ帇鍒楁暟鎹?///
/// 杩斿洖鍙嶅簭鍒楀寲鍚庣殑 ColumnValue Vec
pub fn decompress_column(compressed: &CompressedColumn) -> io::Result<Vec<ColumnValue>> {
    let raw = lz4_flex::decompress(&compressed.data, compressed.original_size)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    deserialize_column(&raw)
}

/// 浠庡瓧鑺傚弽搴忓垪鍖?ColumnValue Vec
fn deserialize_column(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    let mut values = Vec::new();
    let mut pos = 0;

    while pos < data.len() {
        let tag = data[pos];
        pos += 1;

        match tag {
            0x00 => values.push(ColumnValue::Null),
            0x01 => {
                if pos + 8 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Int64"));
                }
                let v = i64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
                values.push(ColumnValue::Int64(v));
                pos += 8;
            }
            0x02 => {
                if pos + 8 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Float64"));
                }
                let v = f64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
                values.push(ColumnValue::Float64(v));
                pos += 8;
            }
            0x03 => {
                if pos + 2 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "String len"));
                }
                let len = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
                pos += 2;
                if pos + len > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "String data"));
                }
                let s = String::from_utf8_lossy(&data[pos..pos + len]).to_string();
                values.push(ColumnValue::String(s));
                pos += len;
            }
            0x04 => {
                if pos >= data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Bool"));
                }
                values.push(ColumnValue::Bool(data[pos] != 0));
                pos += 1;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unknown column value tag: {}", tag),
                ))
            }
        }
    }

    Ok(values)
}

/// 鎵归噺鍘嬬缉澶氬垪
///
/// 杩斿洖姣忓垪鐨勫帇缂╃粨鏋滐紙None = 鏈帇缂╋級
pub fn compress_columns(
    columns: &[ColumnBlock],
    config: &CompressConfig,
) -> Vec<Option<CompressedColumn>> {
    columns.iter().map(|col| compress_column(col, config)).collect()
}

/// 璁＄畻鍘嬬缉缁熻
pub struct CompressStats {
    pub total_columns: usize,
    pub compressed_columns: usize,
    pub original_bytes: usize,
    pub compressed_bytes: usize,
    pub best_ratio: f64,
    pub avg_ratio: f64,
}

impl CompressStats {
    pub fn from_results(results: &[Option<CompressedColumn>]) -> Self {
        let total_columns = results.len();
        let compressed: Vec<&CompressedColumn> = results.iter().filter_map(|r| r.as_ref()).collect();
        let compressed_columns = compressed.len();

        let original_bytes: usize = compressed.iter().map(|c| c.original_size).sum();
        let compressed_bytes: usize = compressed.iter().map(|c| c.compressed_size).sum();

        let best_ratio = compressed
            .iter()
            .map(|c| c.ratio)
            .fold(f64::MAX, f64::min);

        let avg_ratio = if compressed_columns > 0 {
            compressed_bytes as f64 / original_bytes as f64
        } else {
            1.0
        };

        CompressStats {
            total_columns,
            compressed_columns,
            original_bytes,
            compressed_bytes,
            best_ratio,
            avg_ratio,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_int_column(values: &[i64]) -> ColumnBlock {
        let mut col = ColumnBlock::new();
        col.row_count = values.len();
        for &v in values {
            col.data.push(ColumnValue::Int64(v));
            col.null_bitmap.push(false);
        }
        col
    }

    fn make_string_column(values: &[&str]) -> ColumnBlock {
        let mut col = ColumnBlock::new();
        col.row_count = values.len();
        for &s in values {
            col.data.push(ColumnValue::String(s.to_string()));
            col.null_bitmap.push(false);
        }
        col
    }

    #[test]
    fn test_compress_decompress_int() {
        let col = make_int_column(&(0..1000).collect::<Vec<_>>());
        let config = CompressConfig::default();

        let compressed = compress_column(&col, &config).unwrap();
        assert!(compressed.ratio < 1.0);
        assert!(compressed.compressed_size < compressed.original_size);

        let decompressed = decompress_column(&compressed).unwrap();
        assert_eq!(decompressed.len(), 1000);
        for (i, cv) in decompressed.iter().enumerate() {
            assert_eq!(*cv, ColumnValue::Int64(i as i64));
        }
    }

    #[test]
    fn test_compress_decompress_string() {
        let col = make_string_column(&["hello"; 500]);
        let config = CompressConfig::default();

        let compressed = compress_column(&col, &config).unwrap();
        // 閲嶅瀛楃涓插帇缂╂瘮搴旇寰堥珮
        assert!(compressed.ratio < 0.5, "ratio = {}", compressed.ratio);

        let decompressed = decompress_column(&compressed).unwrap();
        assert_eq!(decompressed.len(), 500);
    }

    #[test]
    fn test_skip_small_column() {
        let col = make_int_column(&[1, 2, 3]);
        let config = CompressConfig::default();
        assert!(compress_column(&col, &config).is_none());
    }

    #[test]
    fn test_disabled() {
        let col = make_int_column(&(0..10000).collect::<Vec<_>>());
        let config = CompressConfig::disabled();
        assert!(compress_column(&col, &config).is_none());
    }

    #[test]
    fn test_compress_stats() {
        let cols = vec![
            make_int_column(&(0..1000).collect::<Vec<_>>()),
            make_string_column(&["hello"; 500]),
            make_int_column(&[1, 2, 3]), // too small
        ];
        let config = CompressConfig::default();
        let results = compress_columns(&cols, &config);
        let stats = CompressStats::from_results(&results);

        assert_eq!(stats.total_columns, 3);
        assert_eq!(stats.compressed_columns, 2);
        assert!(stats.avg_ratio < 1.0);
    }
}
