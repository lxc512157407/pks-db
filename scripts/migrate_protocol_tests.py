#!/usr/bin/env python3
"""S6: protocol test migration — src/protocol/*_tests.rs → tests/protocol/ (root integration tests)"""

from pathlib import Path
import re

REPO = Path('.')

# 1. Rename map (old → new) — strip round*/bughunt* prefix, disambiguate collision
RENAME = {
    'protocol_boundary_bug_hunt_tests.rs': 'protocol_boundary_bug_hunt_tests.rs',
    'protocol_boundary_simple_tests.rs': 'protocol_boundary_simple_tests.rs',
    'protocol_boundary_tests.rs': 'protocol_boundary_tests.rs',
    'protocol_error_code_complete_tests.rs': 'protocol_error_code_complete_tests.rs',
    'protocol_event_tests.rs': 'protocol_event_tests.rs',
    'protocol_exception_tests.rs': 'protocol_exception_tests.rs',
    'protocol_filter_boundary_tests.rs': 'protocol_filter_boundary_tests.rs',
    'protocol_filter_bug_verification_tests.rs': 'protocol_filter_bug_verification_tests.rs',
    'protocol_filter_core_bug_verification_tests.rs': 'protocol_filter_core_bug_verification_tests.rs',
    'protocol_filter_edge_cases_tests.rs': 'protocol_filter_edge_cases_tests.rs',
    'protocol_filter_invariant_tests.rs': 'protocol_filter_invariant_tests.rs',
    'protocol_filter_tests.rs': 'protocol_filter_tests.rs',
    'protocol_final_coverage_tests.rs': 'protocol_final_coverage_tests.rs',
    'protocol_fuzz_corpus_supplement_tests.rs': 'protocol_fuzz_corpus_supplement_tests.rs',
    'protocol_fuzz_corpus_tests.rs': 'protocol_fuzz_corpus_tests.rs',
    'protocol_mod_tests.rs': 'protocol_mod_tests.rs',
    'protocol_operation_boundary_tests.rs': 'protocol_operation_boundary_tests.rs',
    'protocol_operation_helpers_tests.rs': 'protocol_operation_helpers_tests.rs',
    'protocol_operation_tests.rs': 'protocol_operation_tests.rs',
    'protocol_request_helper_tests.rs': 'protocol_request_helper_tests.rs',
    'protocol_request_tests.rs': 'protocol_request_tests.rs',
    'protocol_response_batch_invariant_tests.rs': 'protocol_response_batch_invariant_tests.rs',
    'protocol_response_batch_tests.rs': 'protocol_response_batch_tests.rs',
    'protocol_response_builders_tests.rs': 'protocol_response_builders_tests.rs',
    'protocol_response_error_boundary_tests.rs': 'protocol_response_error_boundary_tests.rs',
    'protocol_response_error_code_tests.rs': 'protocol_response_error_code_tests.rs',
    'protocol_response_error_tests.rs': 'protocol_response_error_tests.rs',
    'protocol_response_method_tests.rs': 'protocol_response_method_tests.rs',
    'protocol_response_warning_tests.rs': 'protocol_response_warning_tests.rs',
    'protocol_types_invariant_tests.rs': 'protocol_types_invariant_tests.rs',
    'protocol_types_tests.rs': 'protocol_types_tests.rs',
    'round05_filter_injection_tests.rs': 'filter_injection_tests.rs',
    'round31_protocol_validation_boundary_tests.rs': 'protocol_validation_boundary_tests.rs',
    # Collision: round33 -> protocol_boundary_tests already exists -> disambiguate
    'round33_protocol_boundary_tests.rs': 'protocol_boundary_builtin_tests.rs',
    'round40_security_hunt_hardening_tests.rs': 'security_hunt_hardening_tests.rs',
}

# 2. Create target directory
root_tests_dir = REPO / 'tests' / 'protocol'
root_tests_dir.mkdir(parents=True, exist_ok=True)

# 3. Process each file
src_dir = REPO / 'src' / 'protocol'
moved = []

for old_name, new_name in RENAME.items():
    src_file = src_dir / old_name
    if not src_file.exists():
        print(f"SKIP (not found): {src_file}")
        continue

    text = src_file.read_text(encoding='utf-8', errors='ignore')

    # Path rewrites for root integration tests:
    text = re.sub(r'crate::protocol::', 'pks_db::protocol::', text)
    text = re.sub(r'crate::error::', 'pks_db::error::', text)
    text = re.sub(r'crate::storage::', 'pks_db::storage::', text)

    target_file = root_tests_dir / new_name
    target_file.write_text(text, encoding='utf-8')
    src_file.unlink()
    moved.append(new_name)
    print(f"Moved: {old_name} → {target_file}")

# 4. Clean up mod.rs declarations in src/protocol/mod.rs
mod_rs = REPO / 'src' / 'protocol' / 'mod.rs'
if mod_rs.exists():
    lines = mod_rs.read_text(encoding='utf-8').splitlines()
    new_lines = []
    i = 0
    removed = 0
    while i < len(lines):
        line = lines[i]
        # Match pattern: #[cfg(test)] followed by mod XXX;
        if line.strip().startswith('#[cfg(test)]'):
            if i + 1 < len(lines) and lines[i + 1].strip().startswith('mod '):
                mod_name = lines[i + 1].strip()
                m = re.match(r'mod\s+([A-Za-z0-9_]+)\s*;', mod_name)
                if m:
                    mod_stem = m.group(1)
                    # Check if this stem corresponds to any old_name or new_name
                    corresponding = [
                        old for old, new in RENAME.items()
                        if new.replace('_tests.rs', '') == mod_stem
                        or old.replace('_tests.rs', '') == mod_stem
                    ]
                    if corresponding:
                        i += 2
                        removed += 1
                        continue
        new_lines.append(line)
        i += 1

    mod_rs.write_text('\n'.join(new_lines) + '\n', encoding='utf-8')
    print(f"\nCleaned src/protocol/mod.rs: removed {removed} #[cfg(test)] mod declarations")

# 5. Remove empty src/protocol/*/mod.rs files
for mod_file in src_dir.glob('*/mod.rs'):
    content = mod_file.read_text(encoding='utf-8', errors='ignore')
    if '#[cfg(test)]' in content or 'mod ' not in content:
        mod_file.unlink()
        print(f"Removed empty test mod.rs: {mod_file}")

print(f"\n=== SUMMARY ===")
print(f"Total migrated to tests/protocol/: {len(moved)} files")
