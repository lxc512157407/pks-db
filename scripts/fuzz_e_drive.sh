#!/usr/bin/env bash
# cargo-fuzz 包装脚本（2026-10-08 约定，见 AGENTS.md「构建产物治理纪律」）
# 插桩编译 target 外置 E 盘，避免堆满 F:；语料 fuzz/corpus、崩溃样本 fuzz/artifacts 不受影响。
# 用法：
#   scripts/fuzz_e_drive.sh run  <fuzz_target> [-- -max_total_time=600 ...]
#   scripts/fuzz_e_drive.sh build <fuzz_target>
#   scripts/fuzz_e_drive.sh coverage <fuzz_target>   # 覆盖率网页（coverage 结果走 E 盘，语料分析照常）
set -euo pipefail

export CARGO_TARGET_DIR='E:\pks-fuzz-target'
cd "$(dirname "$0")/../fuzz"
exec cargo fuzz "$@"
