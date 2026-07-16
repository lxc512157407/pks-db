#!/usr/bin/env python3
"""
性能回归检测脚本

目的：检测benchmark是否导致性能显著下降
标准：允许性能下降不超过5%（避免噪声误报）

使用方法：
  python3 scripts/check-performance-regression.py benchmark_dir --threshold 5.0
"""

import argparse
import json
import sys
from pathlib import Path
import re


def parse_criterion_json(json_path: Path) -> dict:
    """解析criterion生成的JSON报告"""
    try:
        with open(json_path, 'r', encoding='utf-8') as f:
            return json.load(f)
    except FileNotFoundError:
        print(f"⚠️ Benchmark报告未找到: {json_path}")
        return {}
    except json.JSONDecodeError as e:
        print(f"⚠️ Benchmark报告JSON格式错误: {e}")
        return {}


def extract_benchmark_results(criterion_dir: Path) -> dict:
    """从criterion目录中提取所有benchmark结果"""
    results = {}

    # 遍历criterion目录中的所有benchmark
    for benchmark_dir in criterion_dir.glob("*/"):
        benchmark_name = benchmark_dir.name

        # 查找最新的benchmark JSON报告
        json_files = list(benchmark_dir.glob("**/benchmark.json"))
        if not json_files:
            continue

        # 使用最新的JSON文件
        latest_json = max(json_files, key=lambda p: p.stat().st_mtime)
        data = parse_criterion_json(latest_json)

        if data:
            results[benchmark_name] = {
                'mean': data.get('mean', {}).get('point_estimate'),
                'std_dev': data.get('std_dev', {}).get('point_estimate'),
                'median': data.get('median', {}).get('point_estimate'),
            }

    return results


def compare_performance(baseline_results: dict, new_results: dict, threshold: float) -> bool:
    """比较基准性能和新性能，检测回归"""
    if not baseline_results:
        print("⚠️ 未找到基线性能数据，建立新基线")
        return True

    print(f"\n📊 性能对比报告:")
    print(f"  允许性能下降阈值: {threshold:.2f}%")
    print(f"  对比基准数量: {len(baseline_results)}")

    all_passed = True
    significant_changes = []

    for benchmark_name in new_results:
        if benchmark_name not in baseline_results:
            continue

        baseline_mean = baseline_results[benchmark_name]['mean']
        new_mean = new_results[benchmark_name]['mean']

        if baseline_mean is None or new_mean is None:
            continue

        # 计算性能变化百分比（越小越好）
        performance_change = ((new_mean - baseline_mean) / baseline_mean) * 100

        # 判断是否超过阈值
        if performance_change > threshold:
            all_passed = False
            significant_changes.append({
                'name': benchmark_name,
                'baseline': baseline_mean,
                'new': new_mean,
                'change': performance_change,
            })

            print(f"\n❌ 性能回归: {benchmark_name}")
            print(f"  基线: {baseline_mean:.2f} ns")
            print(f"  新值: {new_mean:.2f} ns")
            print(f"  变化: +{performance_change:.2f}%")
        elif performance_change < -threshold:
            # 性能提升（好事情）
            print(f"\n✅ 性能提升: {benchmark_name}")
            print(f"  基线: {baseline_mean:.2f} ns")
            print(f"  新值: {new_mean:.2f} ns")
            print(f"  变化: {performance_change:.2f}%")

    # 总结报告
    if all_passed:
        print(f"\n✅ 所有benchmark性能变化在允许范围内")
    else:
        print(f"\n❌ {len(significant_changes)}个benchmark检测到性能回归")
        print("\n🔧 建议:")
        print("  1. 检查最近的代码变更")
        print("  2. 验证算法复杂度是否变化")
        print("  3. 确认是否有意外的性能降级")

    return all_passed


def main():
    parser = argparse.ArgumentParser(description='性能回归检测')
    parser.add_argument('criterion_dir', help='criterion报告目录路径')
    parser.add_argument('--baseline-dir', help='基线criterion目录路径')
    parser.add_argument('--threshold', help='允许性能下降的百分比阈值', type=float, default=5.0)

    args = parser.parse_args()

    criterion_path = Path(args.criterion_dir)
    if not criterion_path.exists():
        print(f"❌ Criterion目录不存在: {criterion_path}")
        sys.exit(1)

    # 提取新的benchmark结果
    new_results = extract_benchmark_results(criterion_path)

    if not new_results:
        print("⚠️ 未找到任何benchmark结果")
        sys.exit(0)

    # 确定基线结果
    if args.baseline_dir:
        baseline_path = Path(args.baseline_dir)
        baseline_results = extract_benchmark_results(baseline_path)
    else:
        # 尝试从已保存的基线目录加载
        baseline_path = Path('scripts/.performance-baseline')
        if baseline_path.exists():
            baseline_results = extract_benchmark_results(baseline_path)
            print(f"📈 从基线目录加载: {baseline_path}")
        else:
            baseline_results = {}

    # 比较性能
    passed = compare_performance(baseline_results, new_results, args.threshold)

    # 如果检测通过且没有旧基线，保存新基线
    if passed and not baseline_results:
        print(f"\n💾 保存新性能基线到: scripts/.performance-baseline")
        import shutil
        shutil.copytree(criterion_path, 'scripts/.performance-baseline', dirs_exist_ok=True)

    sys.exit(0 if passed else 1)


if __name__ == '__main__':
    main()
