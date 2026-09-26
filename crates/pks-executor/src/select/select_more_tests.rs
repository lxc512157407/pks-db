#[path = "../select_insert_cov_tests.rs"]
mod select_insert_cov_tests;

// plan41.1 P0 批次O：复合/JOIN 路径 on_result + 重复主键
#[path = "../select_hooks_cov_tests.rs"]
mod select_hooks_cov_tests;

// plan51 P0：Arrow 列式直通测试（裸全表 select + arrow 出口）
#[cfg(all(test, feature = "payload_formats"))]
#[path = "../select_arrow_passthrough_tests.rs"]
mod select_arrow_passthrough_tests;

#[cfg(all(test, feature = "payload_formats"))]
#[path = "../p0_passthrough_bench_tests.rs"]
mod p0_passthrough_bench_tests;
