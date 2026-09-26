//! read_csv 类型推断与提升（自 read_csv_table_fn.rs 拆出，2026-09-26）：
//! decimal/temporal/自定义格式列的采样检测（detect_*）、schema 提升
//! （apply_*）与批次值级重建（promote_*），对拍 DuckDB CSV sniffer。

/// 日期部分的格式（歧义由多行候选收敛消解）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateFmt {
    /// `YYYY-MM-DD`
    Iso,
    /// `MM-DD-YYYY` / `MM/DD/YYYY`
    Mdy4,
    /// `DD-MM-YYYY` / `DD/MM/YYYY`
    Dmy4,
    /// `MM-DD-YY`（两位年：>=51 → 19yy，否则 20yy）
    Mdy2,
    /// `DD-MM-YY`
    Dmy2,
    /// `YYYY.MM.DD`
    YmdDot,
    /// `YY.MM.DD`
    YmdDot2,
}

/// 采样检测出的时间语义。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TemporalKind {
    /// `HH:MM[:SS[.fff]]`（24 小时）
    Time,
    Date(DateFmt),
    Timestamp(DateFmt),
}

mod promote_columns_opt;
mod promote_date_parse;
mod promote_decimal;
mod promote_temporal;

pub use promote_columns_opt::*;
pub use promote_date_parse::*;
pub use promote_decimal::*;
pub use promote_temporal::*;
