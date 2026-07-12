#!/usr/bin/env bash
# 冲突和重复文件处理建议
# 请手动检查后执行相应的命令

# 疑似重复文件 - 请比较内容后决定是否删除
# 检查: diff tests/ffx_engine_deep_boundary_tests.rs tests/与 ffx_engine_boundary_tests.rs 内容相似，可能需要合并
# 如果相同: git rm tests/ffx_engine_deep_boundary_tests.rs
# 如果不同: git mv tests/ffx_engine_deep_boundary_tests.rs tests/ffx_engine_deep_boundary_tests.rs_bak

# 冲突文件 - 需要手动决定处理方式
# 手动检查: tests/cli_deep_boundary_tests.rs vs tests/目标文件 cli_boundary_tests.rs 已存在但内容不同
# 可能需要: git mv tests/cli_deep_boundary_tests.rs tests/cli_deep_boundary_tests.rs_specific

# 手动检查: tests/crypto_deep_boundary_tests.rs vs tests/目标文件 crypto_boundary_tests.rs 已存在但内容不同
# 可能需要: git mv tests/crypto_deep_boundary_tests.rs tests/crypto_deep_boundary_tests.rs_specific

# 手动检查: tests/executor_pipeline_deep_boundary_tests.rs vs tests/目标文件 executor_pipeline_boundary_tests.rs 已存在但内容不同
# 可能需要: git mv tests/executor_pipeline_deep_boundary_tests.rs tests/executor_pipeline_deep_boundary_tests.rs_specific

