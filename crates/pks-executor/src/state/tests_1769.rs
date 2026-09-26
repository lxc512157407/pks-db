#[path = "../state_cov_tests.rs"]
mod state_cov_tests;

// plan41.1 P0 批次N：builder 家族 + select 深臂 + uid 回填
#[path = "../state_select_cov_tests.rs"]
mod state_select_cov_tests;

// plan41.1 P0 批次N：F4 批量事务 flush 失败臂（failpoints 门）
#[cfg(all(test, feature = "failpoints"))]
#[path = "state_batch_fp_tests.rs"]
mod state_batch_fp_tests;
