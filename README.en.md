# PKS-DB: A Multi-Form Database in Pure Rust

**English | [简体中文](README.md)**

<p align="center">
  <strong>One kernel, five deployment forms: embedded / client-server / distributed / AI-native / cloud-native</strong>
</p>

<p align="center">
  <strong>General-purpose OLTP x native multimodality: traditional database capabilities and native vector / full-text / hybrid search in ONE database, on ONE copy of data, with zero sync</strong>
</p>

> **Positioning**: shipping vectors only and asking users to pair them with a separate traditional database is structurally weaker than PostgreSQL + pgvector. The goal is ONE PKS-DB deployment carrying both business master data and hybrid vector/full-text queries; gaps on the OLTP side are work items, not design boundaries. See [OLTP track decision](docs/design/oltp-track-decision-20261002.md).

<p align="center">
  <img src="https://img.shields.io/badge/language-Rust-orange" alt="Rust">
  <img src="https://img.shields.io/badge/license-Apache%202.0-blue" alt="License">
  <img src="https://img.shields.io/badge/protocol-DSQP%20v1.5-green" alt="DSQP">
  <img src="https://img.shields.io/badge/storage-PaxBackend%20(PAX%20columnar)-purple" alt="PaxBackend">
  <img src="https://img.shields.io/badge/crypto-SM2%2FSM3%2FSM4%2FSM9-red" alt="Chinese national cryptography (GM)">
  <img src="https://img.shields.io/badge/consensus-Multi--Raft-cyan" alt="Multi-Raft">
  <img src="https://img.shields.io/crates/v/pks-db?color=blueviolet" alt="Version">
</p>

---

## 📖 Contents

- [What is PKS-DB?](#what-is-pks-db)
- [Five Deployment Forms](#five-deployment-forms)
- [Core Features](#core-features)
- [Plugin-First Architecture](#plugin-first-architecture)
- [Getting Started](#getting-started)
- [Compile-Time Optional Packaging](#compile-time-optional-packaging)
- [CI/CD Quality Gates](#cicd-quality-gates)
- [Performance Baselines](#performance-baselines)
- [Project Structure](#project-structure)
- [Documentation](#documentation)
- [License](#license)

---

## What is PKS-DB?

PKS-DB is a **multi-form database written in pure Rust** — one kernel covering five deployment forms. Its core is a **pipeline + cross-cutting-concern** architecture: a single binary processing pipeline plus hook mount points; cross-cutting capabilities attach to those mount points as plugins.

### Positioning at a Glance

| Form | Scenario | Highlights |
|------|----------|------------|
| **Embedded** | In-process calls, zero network overhead | DSQP JSON direct execution, no SQL-injection surface |
| **Client-Server** | Classic C/S topology | MCP server over HTTP/SSE |
| **Distributed** | Multi-Raft + sharding | Strong consistency + rack-aware + automatic shard split |
| **AI-Native** | Primary storage for AI agents | Vector search + GraphRAG + AI query optimizer |
| **Cloud-Native** | Disaggregated storage/compute | Object storage (S3/OSS/MinIO) + hot/cold tiering + serverless |

### Data Flow

```
                    ┌──── Entry layer (auth / access log) ────┐
                    │                                         │
   DSQP JSON ──────►│  ① auth  ② gate  ③ WAL  ④ batching    │
   SQL (sqlparser) ►│                                         │
                    └────────────┬────────────────────────────┘
                                 │
                    ┌────────────▼────────────────────────────┐
                    │        PaxBackend (PAX columnar)        │
                    │  bitcask L0 hot-tier row buffer         │
                    │  vector index HNSW / DiskANN            │
                    │  spatial index R*-Tree                  │
                    │  full-text index BM25                   │
                    │  graph store GraphStore + Cypher        │
                    └─────────────────────────────────────────┘
```

---

## Five Deployment Forms

### 1. Embedded (default)

```rust
use pks_db::{PksDb, DsqpRequest, DsqpOperation};
use serde_json::json;
use std::collections::HashMap;

let db = PksDb::open_memory()?;

// Insert
db.execute(&DsqpRequest {
    operation: DsqpOperation::Insert,
    table: "users".into(),
    data: HashMap::from([
        ("name".into(), json!("Alice")),
        ("age".into(), json!(28)),
    ]),
    ..Default::default()
})?;

// Query
let res = db.execute(&DsqpRequest {
    operation: DsqpOperation::Select,
    table: "users".into(),
    filters: HashMap::from([("users".into(), json!({"age": {"$gt": 25}}))]),
    fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
    ..Default::default()
})?;
```

### 2. Distributed (Multi-Raft)

```bash
# 3-node cluster, Multi-Raft per-shard independent election on every node
cargo run -- --node-id 1 --raft-port 9001 --peers 2@localhost:9002,3@localhost:9003
```

- Per-shard independent election + Pre-Vote (protection against disruptive servers)
- Rack-aware session gate + automatic shard split
- GroupCommitWal (1ms window, configurable) + SM9 node Raft authentication

### 3. Chinese National Cryptography (GM / Xinchuang)

```bash
# The crypto-gm feature enables the full SM2/SM3/SM4/SM9 GM stack
cargo build --release --features crypto-gm
```

- SM2 sign/verify + SM3 hash-chained audit log
- SM4-GCM transparent encryption (column-level / table-level)
- SM9 user-session authentication + node Raft authentication

---

## Core Features

| Feature | Description |
|---|---|
| **Five deployment forms** | Embedded / C/S / distributed / AI-native / cloud-native — one kernel |
| **DSQP v1.5 protocol** | Declarative JSON query protocol, 60+ operations, no SQL-injection surface |
| **PaxBackend columnar storage** | PAX-format column store + bitcask L0 hot-tier row buffer |
| **Multi-Raft distributed** | Per-shard independent election + automatic shard split + gRPC throughout |
| **Full GM cryptography stack** | SM2/SM3/SM4/SM9 (packaged on demand via the `crypto-gm` feature) |
| **Plugin-first architecture** | PksHook with 14 mount points; every cross-cutting concern is a plugin |
| **Spatial indexing** | R*-Tree dynamic insert/delete + `.pksr` persistence + KNN/window/radius queries |
| **Graph queries** | Cypher subset (MATCH/WHERE/variable-length paths) + GraphRAG |
| **Vector search** | HNSW + DiskANN + GPU acceleration + BM25 full-text |
| **PITR** | DataFusion-native `FOR SYSTEM_TIME AS OF` |
| **AI-native** | observe/subscribe/call operations purpose-built for AI agents |
| **OCC transactions** | Explicit-transaction write buffer + snapshot isolation + crash recovery |

---

## Plugin-First Architecture

The core design principle of PKS-DB: **any cross-cutting capability (authorization / audit / encryption / data masking / CDC / monitoring / RLS / …) is by default implemented as a `PksHook` plugin attached to a mount point — never written into the main path.**

```
        ┌───────────────── hook pipeline ─────────────────┐
        │                                                 │
  request ──► on_access ──► before_gate ──► before_wal ──► before_batch ──► before_node ──► execute
                              │                 │               │                │
                        permission gate      WAL fsync      Raft batching       apply
                              │                 │               │                │
                         after_gate ◄──── after_wal ◄──── after_batch ◄──── after_node
```

Existing plugin examples (`crates/pks-engine/src/hooks/adapters/`, one file per plugin):
- `AccessLogHook` (on_access) — access logging
- `AuthzHook` / `FreshnessHook` (before_gate) — authorization / freshness
- `HotRegionHook` / `AuditValueHook` (after_wal) — hot region / audit
- `RaftFlowHook` (on_batch) — Raft batching

---

## Getting Started

### Build

```bash
# Default feature set (distributed + GM crypto + vector + graph + spatial + full SQL;
# excludes C/S HTTP, object-store cold tier, PG wire)
cargo build --release

# Minimal footprint (plaintext + API-key auth)
cargo build --release --no-default-features

# Xinchuang scenario (GM crypto + ARM64)
cargo build --release --target aarch64-unknown-linux-gnu --features crypto-gm
```

### Tiered Tests & Builds (friendly to low-spec machines)

Heavy targets (TPC-H/vector benchmarks, performance scripts under `tests/`) are **not compiled by default** — `cargo test` builds only 4 binaries + 500 regular test targets, so a fresh clone isn't crushed by 20 rustc processes:

```bash
cargo test                        # default test set (correctness regression)
just test-fast                    # release-fast tier for quick iteration (no LTO + incremental)
just diag                         # 600K-line three-layer scan diagnostics (tiered reconciliation)
cargo test --features manual-bench --test bench_csv_100m_stress   # heavy benchmarks on demand
```

Before a first full build, consider `export CARGO_BUILD_JOBS=4` (4-core/8GB machines).
Full tiering notes and BEFORE/AFTER build data: `benches/reports/build_profile_report.md`.

### Python (zero install, direct ctypes)

```python
from pksdb import PksDb

db = PksDb()  # loads the dll, opens an in-memory database

# DSQP operations
db.execute({
    "operation": "insert",
    "table": "users",
    "data": {"name": "Alice", "age": 28}
})

result = db.execute({
    "operation": "select",
    "table": "users",
    "filters": {"users": {"age": {"$gt": 25}}},
    "fields": {"users": ["name", "age"]}
})
```

**No `pip install`, no PyO3.** After `cargo build --release`, just point the SDK at the dll path.

### DSQP Protocol

```json
{
  "operation": "select",
  "table": "users",
  "filters": { "users": { "status": 1, "age": { "$gt": 25 } } },
  "fields": { "users": ["id", "name"] },
  "pagination": { "limit": 10, "offset": 0 },
  "order_by": [{ "field": "name", "direction": "asc" }],
  "sensitive": ["email"]
}
```

Supported filter operators: `$eq` / `$ne` / `$gt` / `$gte` / `$lt` / `$lte` / `$in` / `$like`

---

## Compile-Time Optional Packaging

Plugin-first covers *runtime* opt-in (install a hook and it exists; don't install it and it doesn't). Cargo features cover *compile-time* opt-in (capabilities not needed are not compiled into the binary at all).

| Feature | Capability | Fallback when off |
|---------|------------|-------------------|
| `crypto-gm` | SM2/SM3/SM4/SM9 GM cryptography | PassthroughEncryptor plaintext + API-key auth |
| `distributed` | Multi-Raft + gRPC | single-node mode |
| `vector-search` | HNSW + DiskANN vector search | not compiled |
| `graph` | GraphStore + Cypher + GraphRAG | not compiled |
| `spatial` | R*-Tree spatial index | not compiled |
| `gpu` | GPU vector acceleration | CPU scalar path |
| `sql-compat` | SQL compatibility layer | not compiled |
| `http-server` | MCP HTTP/SSE server | in-process / stdio only |
| `object-store` | S3/OSS/MinIO cold tier (cloud-native form) | LocalFile cold tier |
| `pg-wire` | PostgreSQL wire protocol | native / HTTP entry only |
| `pg-wire-tls` | PG wire TLS | plaintext (explicit opt-in) |

Minimal feature set per deployment form:

| Form | Minimal feature set |
|---|---|
| Embedded | `--no-default-features --features embedded` (vector + fulltext + graph + AI-native + SQL core) |
| Traditional C/S | `--features http-server` (`distributed` implies `http-server`) |
| Distributed | default (`distributed` is in `default`) |
| AI-native | default (`ai-native` + `vector-search` are in `default`) |
| Cloud-native | `--features "distributed,object-store"` (object-store cold tier + stateless compute) |

These combinations are exercised in CI: ARM64 Xinchuang combo, a real MinIO job for `object-store`, and macOS `--no-default-features`.

```bash
# Package only what you need
cargo build --no-default-features --features "crypto-gm,distributed"
```

---

## CI/CD Quality Gates

All 30+ CI gates are blocking (never decorative):

| Gate category | Count | Notes |
|---------------|------|-------|
| Cross-platform matrix | 3 | Linux / Windows / macOS |
| ARM64 Xinchuang | 1 | aarch64 + crypto-gm cross-compile verification |
| Security checks | 9 | info leak / concurrency / crypto / persistence / supply chain / secrets / license / backup |
| Code quality | 4 | file length / test ratio / duplication / comment density |
| Third-party tools | 4 | cargo-deny / jscpd / semgrep / typos |
| Coverage | 1 | cargo-llvm-cov 60% floor + 1% drift regression (current baseline 75%) |
| Timing security | 1 | dudect constant-time verification (SM4/SM2/SM3) |
| Crash recovery | 1 | failpoint fault-injection tests |
| Anti-regression | 2 | built-in-role guardrails + CLAIM invariant lints |
| Fuzzing | 44 | cargo-fuzz targets (bitcask/pax/filter/sql/pgwire/resp/GM crypto…) |

## Performance Baselines

### TPC-H (OLAP queries)

| Metric | Value |
|:---|:---|
| Dataset | SF=0.01 (600,000-row lineitem, 8 tables) |
| Load time | 16.7s (DSQP Insert, batch 1000) |
| Query latency range | 75ms (Q16) – 1.4s (Q21), median **600ms** |
| 5-table JOIN | 531–754ms |
| Decimal128 | zero errors end to end |

Full 22-query results: [`benches/reports/tpch_report.md`](benches/reports/tpch_report.md).

### Comparison with Leading Databases (public data)

| Database | Single-query latency (SF=0.01–0.1) | Notes |
|:---|:---|:---|
| **DuckDB** | ~5–50ms | Native vectorized columnar, in-process zero-copy |
| **ClickHouse** | ~10–80ms | Pure columnar + aggressive pre-aggregation |
| **PostgreSQL** | ~100–500ms | Row store + parallel seq scan |
| **PKS-DB** | 75–1400ms, median ~600ms | PAX columnar + bitcask hot tier + DataFusion |

> Sources: PKS-DB numbers are measured (2026-08-01, 32-core Windows/x86_64); DuckDB/PostgreSQL/ClickHouse from public benchmarks and official docs.
> Full comparison: [`benches/reports/db_comparison_20260801.md`](benches/reports/db_comparison_20260801.md) and [`benches/reports/tpch_gap_analysis.md`](benches/reports/tpch_gap_analysis.md).

### Write Throughput (in-memory mode, single thread)

| Scenario | Throughput | Reference |
|:---|---:|:---|
| 3-column I64 Typed | **40M rows/s** | PostgreSQL COPY ~100K rows/s (**400x**) |
| 25-column mixed Typed | **5.5M rows/s** | PostgreSQL COPY ~100K rows/s (**55x**) |
| 25-column mixed Binary | **2.5M rows/s** | ClickHouse synchronous insert ~1–5M rows/s |

Full multi-dimensional baselines: [`benches/reports/baseline.json`](benches/reports/baseline.json).

---

## Project Structure

```
pks-db/
├── crates/                       # 31 workspace crates — domain logic lives here
│   ├── pks-common/               # base types / DSQP protocol / storage traits
│   ├── pks-hooks/                # PksHook trait + HookRegistry (14 mount points)
│   ├── pks-storage/              # PaxBackend (PAX columnar) + hot/cold tiering
│   ├── pks-bitcask/              # bitcask L0 hot-row buffer + GC
│   ├── pks-vector/               # HNSW / DiskANN / IVF / BM25 / hybrid search
│   ├── pks-graph/ pks-spatial/   # graph storage + Cypher / R*-Tree
│   ├── pks-executor/             # DSQP direct executor (OCC transactions)
│   ├── pks-datafusion/           # Arrow / DataFusion routing and adapters
│   ├── pks-sql-compat/           # SQL dialect compatibility layer
│   ├── pks-distributed/          # Multi-Raft + gRPC + disaggregated compute
│   ├── pks-pgwire/ pks-mywire/ pks-resp/  # PG / MySQL / Redis wire protocols
│   ├── pks-mcp/                  # MCP server (HTTP/SSE)
│   └── pks-engine/ pks-auth/ pks-crypto/ …
├── src/                          # root package pks-db: facade + bin/bench/cli + C ABI
│   ├── lib.rs                    # library entry + C ABI exports
│   ├── hooks/mod.rs              # re-exports pks-hooks (plugins live in that crate)
│   └── protocol/ executor/ …     # thin forwarding layer
├── tests/                        # integration tests (incl. SLT corpus runner)
├── corpus/                       # SQL compatibility corpora (pg-regress / mysql-mtr / native)
├── fuzz/                         # cargo-fuzz targets (44)
├── benches/                      # benchmarks
├── docs/                         # design / plans / audits / gates
└── .github/workflows/            # CI/CD pipeline
```

---

## Documentation

### Getting Started

| Doc | Description |
|------|------|
| [Install Guide](INSTALL.md) | Build & install per platform |
| [Hello World in 3 Minutes](QUICKSTART.md) | Fastest way in |
| [Architecture](docs/architecture.md) | System architecture & design decisions |

### Core Reference

| Doc | Description |
|------|------|
| [DSQP Protocol Spec](docs/dsqp.md) | Complete DSQP v1.5 specification |
| [Roadmap](docs/roadmap.md) | Release planning |
| [GM Compliance](docs/crypto-gm-compliance.md) | SM2/SM3/SM4/SM9 Xinchuang compliance |
| [Audit SOP](docs/AUDIT-SOP.md) | Code review standard |

### Community & Contributing

| Doc | Description |
|:---|:---|
| [Contributing Guide](CONTRIBUTING.md) | Dev environment, code style, PR workflow |
| [Code of Conduct](CODE_OF_CONDUCT.md) | Community standards |
| [Security Policy](SECURITY.md) | Vulnerability reporting & security statements |
| [Governance](docs/GOVERNANCE.md) | Quality gates / test tiering / release cadence / security response / dependency management |
| [Audit SOP](docs/AUDIT-SOP.md) | Code review standard |

---

## License

Apache-2.0
