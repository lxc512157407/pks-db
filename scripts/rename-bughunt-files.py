#!/usr/bin/env python3
"""
重命名 bughunt 测试文件，使其符合铁律 17 命名规范
格式：<module>_bug_verification_tests.rs
"""

import os
import re
from pathlib import Path

TESTS_DIR = Path("tests")

# Bug hunt 文件重命名规则
BUGHUNT_RENAMING = {
    # SSRF 和网络安全相关
    "bughunt_net_guard_ipv6_range_ssrf_tests.rs": "net_guard_ipv6_ssrf_bug_verification_tests.rs",
    "bughunt_net_guard_ipv6_uflow.rs": "net_guard_ipv6_underflow_bug_verification_tests.rs",

    # 执行引擎相关
    "bughunt_batch_evaluate_filter_skip.rs": "batch_evaluate_filter_bug_verification_tests.rs",
    "bughunt_fingerprint_boundary_tests.rs": "fingerprint_boundary_bug_verification_tests.rs",
    "bughunt_pipeline_condition_invariant_tests.rs": "pipeline_condition_invariant_bug_verification_tests.rs",

    # 索引和哈希相关
    "bughunt_delete_hash_collision_tests.rs": "delete_hash_collision_bug_verification_tests.rs",

    # HNSW 向量索引相关
    "bughunt_r10_hnsw_boundary_tests.rs": "hnsw_boundary_bug_verification_tests.rs",
}

def main():
    if not TESTS_DIR.exists():
        print(f"错误：测试目录不存在: {TESTS_DIR}")
        return

    bughunt_files = list(TESTS_DIR.glob("bughunt*.rs"))
    renamed_count = 0
    manual_review = []

    print(f"发现 {len(bughunt_files)} 个 bughunt 文件")

    for old_file in bughunt_files:
        old_name = old_file.name

        if old_name in BUGHUNT_RENAMING:
            new_name = BUGHUNT_RENAMING[old_name]
            new_path = TESTS_DIR / new_name

            if not new_path.exists():
                print(f"git mv tests/{old_name} tests/{new_name}")
                renamed_count += 1
            else:
                print(f"# 冲突：tests/{new_name} 已存在")
                manual_review.append((old_name, new_name))
        else:
            manual_review.append((old_name, "需人工确定重命名"))

    print(f"\n自动重命名：{renamed_count} 个")
    print(f"需人工审查：{len(manual_review)} 个")

    if manual_review:
        print("\n需人工审查的文件：")
        for old, new in manual_review:
            print(f"{old:50} -> {new}")

if __name__ == "__main__":
    main()
