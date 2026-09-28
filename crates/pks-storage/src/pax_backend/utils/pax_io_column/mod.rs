//! pax_io_column（目录化 1:1 下沉）：v4/v5 列帧读取域。

//! PAX 持久化：列级读取与反序列化

use super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_DICT,
    ENC_TAG_V4_FIXED, ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE,
    PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I4, PHYS_I8, PHYS_I16, PHYS_I32, PHYS_I64, PHYS_IPV4,
    PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT, PHYS_RECT, PHYS_STR, PHYS_TIME, PHYS_TIMESTAMP,
    PHYS_U8, PHYS_U16, PHYS_U32, PHYS_U64, PHYS_UUID,
};
use super::pax_io_read::{read_deleted_from_slice, read_keys_from_slice};
use crate::column_chunk_secure::open_column_chunk_if_secure;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::io::{self};

mod cv;
mod helpers;
mod read_block;
mod skip;
mod v4;
mod v5;

#[cfg(test)]
mod pax_io_column_r1_tests;
#[cfg(test)]
mod r28_v4_var_dict_guards_tests;
#[cfg(test)]
mod r29_cold_phys_and_task_arms_tests;
#[cfg(test)]
mod r31_v4_coverage_set_pin_tests;

pub use cv::read_cv_from_slice;
pub(crate) use read_block::{bitmap_to_nulls, fixed_raw_to_typed};
pub use read_block::{read_column_block_from_slice, read_pax_block_parallel};
pub use skip::skip_column_block_from_slice;
