#!/usr/bin/env python3
"""
Analyze coverage report and show module-level breakdown with pass/fail status.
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

        print('=== COVERAGE REPORT SUMMARY ===')
        print(f'Overall Coverage: {percent:.2f}%')
        print(f'Lines Covered: {covered}/{count}')
        print()

        # Extract file-level data
        files = report['data'][0].get('files', [])

        # Group by module (top-level src/ directories)
        modules = {}
        for file in files:
            filename = file.get('filename', '')
            # Normalize path separators first
            normalized = filename.replace('\\', '/')

            # Skip non-src files (after normalization)
            if 'src/' not in normalized:
                continue

            # Handle absolute paths - extract src/ part
            if 'src/' in normalized:
                parts = normalized.split('/')
                try:
                    src_idx = parts.index('src')
                    if src_idx + 1 < len(parts):
                        module = f'src/{parts[src_idx + 1]}'
                    else:
                        continue
                except ValueError:
                    continue

            # Get line coverage
            summary = file.get('summary', {})
            lines_data = summary.get('lines', {})
            line_count = lines_data.get('count', 0)
            line_covered = lines_data.get('covered', 0)

            if line_count == 0:
                continue

            if module not in modules:
                modules[module] = {'covered': 0, 'total': 0}
            modules[module]['covered'] += line_covered
            modules[module]['total'] += line_count

        print('=== MODULE COVERAGE BREAKDOWN ===')
        print('Module                              Coverage  Lines         Status')
        print('-' * 65)

        # Core modules as defined in the PowerShell script
        core_modules = ['src/crypto', 'src/storage/bitcask', 'src/storage/pax_backend',
                       'src/storage/pax', 'src/storage/wal', 'src/executor',
                       'src/protocol', 'src/engine', 'src/config', 'src/error']

        for module, data in sorted(modules.items()):
            cov = (data['covered'] / data['total'] * 100) if data['total'] > 0 else 0
            is_core = module in core_modules
            threshold = 99.0 if is_core else 90.0
            status = 'PASS' if cov >= threshold else 'FAIL'

            print(f'{module:30} {cov:8.2f}%  {data["covered"]:4}/{data["total"]:4}    {status:4}')

        # Calculate overall stats
        total_covered = sum(m['covered'] for m in modules.values())
        total_lines = sum(m['total'] for m in modules.values())
        overall = (total_covered / total_lines * 100) if total_lines > 0 else 0

        print('-' * 65)
        print(f'TOTAL: {overall:8.2f}%  {total_covered:4}/{total_lines:4}')
        print()

        # Count by status
        pass_count = sum(1 for m, d in modules.items()
                        if ((d['covered'] / d['total'] * 100) >= (99.0 if m in core_modules else 90.0)))
        fail_count = len(modules) - pass_count

        print(f'Status Summary: {pass_count} modules PASS, {fail_count} modules FAIL')

        # Exit with appropriate code
        sys.exit(0 if fail_count == 0 else 1)

except Exception as e:
    print(f'Error: {e}')
    import traceback
    traceback.print_exc()
    sys.exit(1)
