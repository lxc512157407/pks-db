# Contributing Guidelines

**English | [简体中文](CONTRIBUTING.md)**

**Version**: v1.0
**Last updated**: 2026-08-21
**Audience**: all PKS-DB contributors

---

## 📢 How to Contribute

### Ways to Contribute

1. ✅ **Report bugs**: [open an Issue](https://github.com/pks-db/pks-db/issues/new?template=bug_report)
2. ✅ **Suggest features**: [open an RFC discussion](https://github.com/pks-db/pks-db/discussions/new)
3. ✅ **Submit code**: [open a PR](https://github.com/pks-db/pks-db/pulls)
4. ✅ **Improve documentation**: [open a docs PR](https://github.com/pks-db/pks-db/pulls)
5. ✅ **Help others**: answer Issues and Discord questions
6. ✅ **Organize events**: meetups, talks, workshops

---

## 🐛 Reporting Bugs

### Bug Report Template

```yaml
name: Bug Report
about: Report a PKS-DB problem
title: '[Bug] '
labels: bug
assignees: ''

---

### Bug Description

Describe the bug briefly (2-3 sentences).

### Steps to Reproduce

1. Step 1
2. Step 2
3. Step 3

### Expected Behavior

Describe what you expected to happen.

### Actual Behavior

Describe what actually happened.

### Environment

- PKS-DB version:
- OS:
- Rust version:
- CPU architecture:
- Memory:

### Logs

Attach relevant logs if any.

### Additional Information

Add anything else that helps resolve the problem.
```

Environment info and logs are **required** (many projects make them optional).

---

## ✨ Suggesting Features

### Feature Proposal Process

#### Step 1: Search existing RFCs (1 minute)
- [ ] Search `docs/rfcs/`
- [ ] Search GitHub Discussions
- [ ] Confirm no duplicate

#### Step 2: Open a Discussion (5 minutes)
- [ ] Create a GitHub Discussion
- [ ] Use the `RFC Proposal` template
- [ ] State motivation and goals

#### Step 3: Gather feedback (1-2 weeks)
- [ ] Wait for community feedback
- [ ] At least 5 supportive replies
- [ ] At least 1 core-team member in support

#### Step 4: Write an RFC (for significant changes)
- [ ] Follow the RFC process (`docs/rfcs/0001-rfc-process.md`)
- [ ] Provide a detailed technical design
- [ ] Provide a performance-impact analysis

---

## 🔧 Submitting Code

### Development Workflow

#### Step 1: Fork & Clone (5 minutes)

```bash
# Fork the PKS-DB repository
# https://github.com/pks-db/pks-db/fork

# Clone your fork
git clone https://github.com/<your-username>/pks-db.git
cd pks-db

# Add the upstream remote
git remote add upstream https://github.com/pks-db/pks-db.git
```

#### Step 2: Create a branch (1 minute)

```bash
# Pull the latest from upstream
git fetch upstream
git checkout upstream/master

# Create a feature branch
git checkout -b <feature-branch-name>
```

**Branch naming**:
- ✅ `fix/<issue-id>-<short-desc>` (bug fix)
- ✅ `feat/<short-desc>` (new feature)
- ✅ `docs/<short-desc>` (docs update)
- ✅ `test/<short-desc>` (test update)
- ✅ `perf/<short-desc>` (performance)
- ✅ `refactor/<short-desc>` (refactor)

#### Step 3: Develop (hours to weeks)

- [ ] Follow the code style (see below)
- [ ] Add unit tests (coverage > 90%)
- [ ] Add doc comments
- [ ] Update related docs (if needed)
- [ ] Pass `clippy` (0 warnings)
- [ ] Pass `rustfmt`
- [ ] Pass all CI checks

#### Step 4: Test (5 minutes)

```bash
# Run all tests (heavy benchmarks/diagnostic scripts are not compiled by default —
# friendly to low-spec machines)
cargo test --all

# Run a specific test
cargo test --test <test-name>

# Run the full CI pre-check
just ci-full
```

**Build tiering** (since 2026-08-20): every bin/example/test is explicitly registered and gated by `required-features` — heavy targets need `--features manual-bench` (diagnostics additionally need `sql-full`) to compile; a default `cargo test` builds only 4 bins + 500 test targets. New test files are **not** auto-included in the default set (they must be registered via `[[test]]`); register perf/diagnostic scripts under the `manual-bench` gate and correctness tests as default. Use `just test-fast` for quick iteration (release-fast tier: no LTO + 16 codegen units + incremental). Details: `benches/reports/build_profile_report.md`.

#### Step 5: Commit (1 minute)

```bash
git add <files>

git commit -m "feat(<scope>): <subject>

<body>

<footer>
Closes #<issue-id>
Co-Authored-By: <name> <email>
"
```

**Commit types**: `feat` / `fix` / `docs` / `test` / `perf` / `refactor` / `style` / `chore` (Conventional Commits; footer required).

#### Step 6: Push & open a PR (2 minutes)

```bash
git push origin <feature-branch-name>
# Then open the PR on GitHub
```

**PR template**:

```yaml
name: Pull Request
about: Contribute code to PKS-DB
title: '[<type>] <subject>'

---

### Description

The purpose of the PR and how it is implemented.

### Type of Change

- [ ] Bug fix (non-breaking)
- [ ] New feature (non-breaking)
- [ ] Breaking change (version bump required)
- [ ] Documentation update
- [ ] Performance improvement
- [ ] Refactor

### Testing

- [ ] Unit tests added
- [ ] Integration tests added
- [ ] All tests pass (`cargo test --all`)
- [ ] Coverage > 90%

### Checklist

- [ ] `clippy` clean (0 warnings)
- [ ] `rustfmt` clean
- [ ] Code follows the style guide
- [ ] Doc comments added
- [ ] Related docs updated
- [ ] All CI checks pass (`just ci-full`)

### Related Issues

Closes #<issue-id>
```

---

## 📖 Code Style Guidelines

### Rust Code Style

#### 1. Naming Conventions

| Kind | Convention | Example |
|------|------|------|
| **Struct** | `PascalCase` | `PaxTable` |
| **Enum** | `PascalCase` | `StorageEngine` |
| **Function** | `snake_case` | `create_table` |
| **Variable** | `snake_case` | `table_count` |
| **Constant** | `SCREAMING_SNAKE_CASE` | `MAX_TABLE_SIZE` |
| **Lifetime** | short lowercase | `'a`, `'de` |
| **Type parameter** | `PascalCase` | `T`, `K`, `V` |

#### 2. Documentation Comments

Public APIs **must** include:
- [ ] A short description (1-2 sentences)
- [ ] Parameters: `/// - \`param\`: …`
- [ ] Returns: `/// # Returns`
- [ ] Errors: `/// # Errors`
- [ ] Examples: `/// # Examples`
- [ ] Panics: `/// # Panics` (if it can panic)
- [ ] Safety: `/// # Safety` (for unsafe code)
- [ ] Performance: `/// # Performance` (if perf-sensitive)

#### 3. Error Handling

- [ ] Every fallible function returns `Result<T, E>`
- [ ] Use custom error types (not `String`)
- [ ] Implement `Display` and `Error`
- [ ] Provide error context (`anyhow::Context` or `thiserror`)

**Error-message i18n policy** (details in [`docs/i18n-design.md`](docs/i18n-design.md)):

- [ ] **Source strings are English**: new user-visible error messages are written in English (the English string is the msgid unique key), e.g. `format!("table not found: {table}")`; Chinese translations live in the `zh_CN` catalog, never in source
- [ ] **External-library errors keep their source chain**: use `#[from]` typed variants (e.g. `PksError::Postcard`); `.to_string()` flattening is forbidden
- [ ] **Branch on error codes**: code that switches on error types matches `PksError::code()` (e.g. `PKS-STORAGE-0001`); **a published code is never reused or redefined** — only new codes may be added
- [ ] **Tests assert on error codes**: new tests match `code()` instead of message text (text can be localized and drifts)

#### 4. Testing Guidelines

**Test-file naming** (no generated prefixes):
- [ ] Test files use **semantic names** describing the behavior under test, e.g. `aeris_filter_boundary_tests.rs`, `write_path_h_repro.rs`
- [ ] **`bughunt`/`debug`/`diagnostic` generated prefixes are forbidden** — a CI naming gate (`scripts/check-test-naming.sh` with a legacy baseline exemption) hard-blocks new violations; legacy files are being restored to the build and renamed in batches ([plan25 B2-1](docs/plans/plan25.md))
- [ ] Repro tests go in `tests/` named `<defect-topic>_repro.rs`; unit tests stay inside the module (`#[cfg(test)] mod`)

**Coverage**:
- [ ] Unit-test coverage > 90%
- [ ] Every public API has tests
- [ ] Every error path has tests

**AAA pattern**:
```rust
#[test]
fn test_create_table_success() {
    // Arrange
    let mut db = PaxTable::new();
    let table_name = "test_table";

    // Act
    let result = db.create_table(table_name);

    // Assert
    assert!(result.is_ok());
}
```

#### 5. Performance-Sensitive Code

- [ ] A performance comment stating algorithmic complexity
- [ ] A Criterion benchmark
- [ ] A note on why the optimization is done this way

#### 6. Plugin-First — Mandatory Development Paradigm

> **This is PKS-DB's core development rule, not a suggestion.** Details in [architecture.md §3.6](docs/architecture.md).

The hook pipeline ([`src/hooks/`](src/hooks/): `PksHook` trait with 10 mount points + `HookRegistry`) is already in place. **Any cross-cutting capability (access logging, authorization, audit, hot region, encryption, data masking, CDC, monitoring, …) is developed as a plugin attached to a mount point — never written into the main path.**

**Every feature PR must answer**:
- [ ] **Can this be a `PksHook` plugin?** If yes → take the plugin path (override the mount-point methods you care about, register into `HookRegistry`).
- [ ] **If it landed in the main path (`leader_dml`/`dispatch_sm9`/executor) — why can't it be a plugin?** No answer → redo it as a plugin.
- [ ] **Did the main path import a concrete plugin type?** Forbidden — the main path knows only `HookRegistry`, never any `XxxHook`.

**Three steps**:
1. Implement the logic as a `PksHook` (override what you care about; the rest inherit default noops)
2. Register it into `HookRegistry` in the builder/config (installed = mounted; not installed = nonexistent)
3. Multiple plugins may compose on the same mount point (executed in registration order)

**Existing examples**: `AccessLogHook` (on_access) / `AuthzHook`·`FreshnessHook` (before_gate) / `HotRegionHook`·`AuditValueHook` (after_wal) / `RaftFlowHook` (on_batch) — see `crates/pks-engine/src/hooks/adapters/` (one file per plugin).

**Forbidden anti-patterns**: scattering cross-cutting logic across main-path branches; making the main path depend on concrete plugin types; plugins bypassing mount points to mutate main-path state directly.

---

## 📝 CLA (Contributor License Agreement)

- ✅ **Individual CLA**: signed by individual contributors
- ✅ **Corporate CLA**: signed by the company for employee contributions

**Flow**: read the CLA → sign by commenting `I have read the CLA and agree to the terms` on your PR → wait for the CLA bot's confirmation. With a verified email on your GitHub account, the first contribution triggers the CLA automatically.

---

## 📚 Related Resources

### Documentation

- [RFC process](docs/rfcs/0001-rfc-process.md)
- [Code of Conduct](CODE_OF_CONDUCT.md)
- [Test standards](docs/TEST_STANDARDS.md)

### Tools

- `just ci-full` — full CI pre-check
- `cargo test` — run tests
- `cargo clippy` — lint
- `cargo fmt` — format

### External References

- [Rust Contributing](https://rust-lang.github.io/rust-project-guide/contributing.html)
- [Linux Contributing](https://www.kernel.org/doc/html/latest/process/submitting-patches.html)
- [PostgreSQL Contributing](https://wiki.postgresql.org/wiki/Submitting_a_Patch)

---

## Project Overview

PKS-DB is a database written in pure Rust. Its defining traits: zero SQL overhead (direct DSQP-protocol execution), homegrown Bitcask + PAX dual engine, the full SM2/SM3/SM4/SM9 GM cryptography stack, HNSW vector search and BM25 full-text search. It is designed for AI-agent workloads and supports multi-language FFI via a C ABI.

---

## Development Environment

### 1. Toolchain

The project uses **Rust Edition 2024** and requires **Rust 1.85.0+** (Edition 2024 stabilized in 1.85). The toolchain is pinned to `stable` (with `clippy` and `rustfmt`) by `rust-toolchain.toml`:

```bash
# Install Rust (if you haven't)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# Clone the repository
git clone https://github.com/lxc512157407/pks-db.git
cd pks-db

# rust-toolchain.toml selects stable + clippy + rustfmt automatically
```

### 2. Compile check

```bash
cargo check --all-targets          # full compile check
cargo build --release              # release build
```

### 3. Optional tools

```bash
cargo install cargo-audit          # vulnerability scanning
cargo install cargo-deny           # license / banned-crate checks
cargo install cargo-semver-checks  # API compatibility
cargo install cargo-fuzz           # fuzzing (needs nightly)
```

### 4. Local pre-check

With [just](https://github.com/casey/just) installed:

```bash
just ci    # everything the CI pipeline runs
```

See [`justfile`](justfile).

---

## Test Organization

PKS-DB follows the test-organization practice of top Rust projects (std, Tokio, Serde).

### Unit vs Integration

| Kind | Location | Access | Purpose | Naming |
|------|------|------|------|----------|
| **Unit tests** | `src/` | private interfaces allowed | single-module logic | `{module}_tests.rs` |
| **Integration tests** | `tests/` | public API only | multi-module cooperation | `{feature}_integration.rs` |

### Writing tests

**AAA pattern**:
```rust
#[test]
fn test_cache_insert_retrieves_value() {
    // Arrange
    let mut cache = Cache::new(10);
    let key = "test_key";
    let value = b"test_value";

    // Act
    cache.insert(key, value);

    // Assert
    assert_eq!(cache.get(key), Some(value));
}
```

**Imports**:
- Unit tests: `use crate::module::…;`
- Integration tests: `use pks_db::module::…;`

### Running tests

```bash
cargo test --package pks-db --lib                    # all unit tests
cargo test --package pks-db --lib storage::cache     # one module
cargo test --package pks-db --test integration       # integration tests
```

Details: [`TEST_STANDARDS.md`](docs/TEST_STANDARDS.md)

---

## Engineering Iron Rules (spread across topic docs)

There is no single master list of iron rules; numbered rules are defined and enforced in topic-specific documents and CI. Consult the doc for your topic:

| Topic | Rule (verified) | Authoritative doc |
|:---|:---|:---|
| File length | Rule 2: ≤400 lines per file (`scripts/check-file-length.sh`, CI advisory) | [`docs/guides/CODE_REVIEW_INTEGRATION.md`](docs/guides/CODE_REVIEW_INTEGRATION.md) |
| Audit disposition comments | Rule 9: every audit finding keeps its disposition comment in source | [`docs/AUDIT-SOP.md`](docs/AUDIT-SOP.md) |
| Error chains | Rule 19: external errors keep their source chain via `#[from]`; `.to_string()` flattening forbidden | [`docs/GOVERNANCE.md`](docs/GOVERNANCE.md) |
| Comments & duplication | Rules 21 (sufficient comments) / 22 (no duplicate code) | [`docs/guides/CODE_REVIEW_INTEGRATION.md`](docs/guides/CODE_REVIEW_INTEGRATION.md) |
| Plugin naming | Rule 25: `category:pks.name` convention | [`docs/plugin-naming.md`](docs/plugin-naming.md) |
| Test assertions | exact assertions / assertion independence | [`docs/TEST_STANDARDS.md`](docs/TEST_STANDARDS.md) |

## Code Style Requirements

### File and function length

- ≤400 lines per file (rule 2, `scripts/check-file-length.sh`, CI advisory mode)
- Functions stay single-responsibility; split into submodules when too long

## Git Workflow

### Branch naming

```
feat/<short-desc>      # new feature
fix/<bug-desc>         # bug fix
docs/<doc-desc>        # docs change
refactor/<refactor-desc>
test/<test-desc>       # test additions
chore/<misc-desc>      # build/deps/config
```

### Commit convention

[Conventional Commits](https://www.conventionalcommits.org/):

```
feat: add IVF-PQ vector search engine
fix: fix SM2 retry edge case
refactor: split executor/mod.rs into submodules
test: add tokenizer boundary tests
docs: update CONTRIBUTING.md
chore: bump dashmap to 6.0
```

Optional scope: `feat(vector): …`, `fix(crypto): …`

### Workflow

```
1. Fork the repository
2. Branch from master: git checkout -b feat/your-feature
3. Develop and commit (Conventional Commits)
4. Local pre-check: just ci
5. Push: git push origin feat/your-feature
6. Open a Pull Request and fill in the checklist
7. Wait for CI green + code review
8. Delete the branch after merge
```

---

## Test Requirements

### Test tiering and separation

Tests are tiered by build profile (see "Build tiering" above): correctness tests compile by default, perf/diagnostic scripts are gated behind `manual-bench`; unit tests (`#[cfg(test)]` in `src/`) and integration tests (`tests/`) follow the [test organization](#test-organization) rules. Assertion standards: [`docs/TEST_STANDARDS.md`](docs/TEST_STANDARDS.md).

## CI Gates

The PKS-DB CI pipeline consists of **12 workflows** (`.github/workflows/`) covering cross-platform builds, quality checks, security audits, fuzzing, performance regression, API stability, and releases:

| Workflow | Purpose |
|:---|:---|
| `ci.yml` | main pipeline: cross-platform matrix + blocking clippy/fmt + quality metrics |
| `quality.yml` | code quality (duplication / test ratio, …) |
| `security-audit.yml` / `codeql-analysis.yml` / `codeql-security.yml` | vulnerability audit + CodeQL static analysis |
| `fuzz.yml` | cargo-fuzz, 10 targets |
| `benchmark.yml` | performance regression |
| `api-stability.yml` | API compatibility (semver) |
| `test-naming-check.yml` | test-file naming gate (no bughunt/debug/diagnostic prefixes) |
| `publish.yml` | release pipeline |
| `changelog-generator.yml` / `dependency-updater.yml` | automation |

## PR Process

1. **Fork & branch**: branch from `master` with a `feat/`/`fix/`/`docs/` prefix
2. **Develop**: follow the topic-doc iron rules (see above)
3. **Local pre-check**: `just ci` passes
4. **Open the PR**: fill in the template checklist
5. **CI green**: wait for all GitHub Actions to pass
6. **Code review**: at least one reviewer approves
7. **Merge**: squash-merge to `master`; the branch is deleted automatically

### Review dimensions

- **Correctness**: sound logic, boundary coverage, complete error handling
- **Maintainability**: clear naming, sufficient comments (rule 21), no duplicate code (rule 22)
- **Architectural discipline**: cross-cutting capabilities must be PksHook plugins, never main-path code (see "Plugin-First")

---

**Last updated**: 2026-08-21
**Status**: ✅ Active (quarterly review)

**Thank you for contributing!** 🎉
