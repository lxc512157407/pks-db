#!/usr/bin/env python3
"""
Analyze coverage report at FILE level (not module level) to identify specific files that need testing.
"""
import json
import sys

try:
    with open('coverage_report/llvm-cov-report.json', 'r', encoding='utf-8') as f:
        report = json.load(f)

    # Extract overall coverage
    if 'data' in report and len(report['data']) > 0:
        totals = report['data'][0].get('totals', {})
        lines = totals.get('lines', {})
        percent = lines.get('percent', 0)
        covered = lines.get('covered', 0)
        count = lines.get('count', 0)

        print('=== FILE-LEVEL COVERAGE ANALYSIS ===')
        print(f'Overall Coverage: {percent:.2f}% ({covered}/{count} lines)')
        print()

        # Extract file-level data
        files = report['data'][0].get('files', [])

        # Core modules path prefixes
        core_modules = ['src/crypto', 'src/storage/bitcask', 'src/storage/pax_backend',
                       'src/storage/pax', 'src/storage/wal', 'src/executor',
                       'src/protocol', 'src/engine', 'src/config', 'src/error']

        file_data = []
        for file in files:
            filename = file.get('filename', '')
            # Normalize path separators
            normalized = filename.replace('\\', '/')

            # Skip non-src files (after normalization)
            if 'src/' not in normalized:
                continue

            # Get line coverage
            summary = file.get('summary', {})
            lines_data = summary.get('lines', {})
            line_count = lines_data.get('count', 0)
            line_covered = lines_data.get('covered', 0)

            if line_count == 0:
                continue

            cov = (line_covered / line_count * 100) if line_count > 0 else 0

            # Determine if core module
            is_core = any(normalized.startswith(prefix) for prefix in core_modules)

            file_data.append({
                'filename': filename,
                'normalized': normalized,
                'covered': line_covered,
                'total': line_count,
                'percent': cov,
                'is_core': is_core
            })

        # Sort by coverage percentage (lowest first)
        file_data.sort(key=lambda x: x['percent'])

        print(f'Total analyzed files: {len(file_data)}')
        print()

        # Show worst 30 files with lowest coverage
        print('=== 30 FILES WITH LOWEST COVERAGE ===')
        print('File                                                        Coverage  Lines         Type')
        print('-' * 90)

        for i, file_info in enumerate(file_data[:30]):
            file_short = file_info['normalized'][-50:]  # Show last 50 chars
            cov = file_info['percent']
            file_type = 'CORE' if file_info['is_core'] else 'NORMAL'

            print(f'{i+1:2d}. {file_short:50} {cov:7.2f}%  {file_info["covered"]:4}/{file_info["total"]:4}  {file_type:6}')

        print()
        print('=== 30 FILES WITH HIGHEST COVERAGE ===')
        print('File                                                        Coverage  Lines         Type')
        print('-' * 90)

        for i, file_info in enumerate(file_data[-30:], 1):
            file_short = file_info['normalized'][-50:]  # Show last 50 chars
            cov = file_info['percent']
            file_type = 'CORE' if file_info['is_core'] else 'NORMAL'

            print(f'{i:2d}. {file_short:50} {cov:7.2f}%  {file_info["covered"]:4}/{file_info["total"]:4}  {file_type:6}')

        # Files with 0% coverage
        zero_coverage = [f for f in file_data if f['percent'] == 0]
        print()
        print(f'=== FILES WITH 0% COVERAGE: {len(zero_coverage)} ===')
        for i, file_info in enumerate(zero_coverage[:20], 1):
            print(f'{i:2d}. {file_info["normalized"]}')

        # Files with excellent coverage (>=95%)
        excellent_coverage = [f for f in file_data if f['percent'] >= 95]
        print()
        print(f'=== FILES WITH EXCELLENT COVERAGE (>=95%): {len(excellent_coverage)} ===')
        for i, file_info in enumerate(excellent_coverage[:20], 1):
            print(f'{i:2d}. {file_info["normalized"]:60} {file_info["percent"]:6.2f}%')

        # Core modules that need urgent attention (<50%)
        core_low_coverage = [f for f in file_data if f['is_core'] and f['percent'] < 50]
        print()
        print(f'=== CORE MODULE FILES WITH URGENT NEED (<50%): {len(core_low_coverage)} ===')
        for i, file_info in enumerate(core_low_coverage[:20], 1):
            print(f'{i:2d}. {file_info["normalized"]:60} {file_info["percent"]:6.2f}%')

        # Generate test suggestions for worst 10 files
        print()
        print('=== TEST GENERATION SUGGESTIONS (WORST 10 FILES) ===')
        print('Priority files that need immediate testing attention:')
        print()

        worst_10 = file_data[:10]
        for i, file_info in enumerate(worst_10, 1):
            print(f'{i}. {file_info["normalized"]}')
            print(f'   Current: {file_info["percent"]:.2f}% ({file_info["covered"]}/{file_info["total"]} lines)')
            print(f'   Priority: {"HIGH (CORE)" if file_info["is_core"] else "MEDIUM (NORMAL)"}')
            print(f'   Suggested test file: tests/{file_info["normalized"].replace("/", "_").replace(".rs", "_tests.rs")}')
            print()

except Exception as e:
    print(f'Error: {e}')
    import traceback
    traceback.print_exc()
    sys.exit(1)
