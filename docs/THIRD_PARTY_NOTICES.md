# THIRD-PARTY NOTICES / 第三方声明

本仓库（PKS-DB）主体代码以 Apache License 2.0 发布（见 `LICENSE`）。
本文件列出仓库内包含的第三方衍生内容与需要保留的版权声明。

## 1. PostgreSQL regress 转换语料

以下目录由 PostgreSQL 源码树的回归测试语料转换而来：

- `corpus/pg-regress-slt/`（210 文件，由 `scripts/pg_regress_to_slt.py`
  从 PostgreSQL `src/test/regress/sql/*.sql` + `expected/*.out` 转换）
- `corpus/pgvector-slt/`（14 文件，对照 pgvector 的 PostgreSQL regress
  期望输出手工转换）

PostgreSQL 与 pgvector 均以 PostgreSQL License 发布（宽松许可，允许复制、
修改、分发，但要求在副本中保留下列版权声明与许可文本）：

```
PostgreSQL Database Management System
(formerly known as Postgres, then as Postgres95)

Portions Copyright (c) 1996-2024, PostgreSQL Global Development Group
Portions Copyright (c) 1994, The Regents of the University of California

Permission to use, copy, modify, and distribute this software and its
documentation for any purpose, without fee, and without a written agreement
is hereby granted, provided that the above copyright notice and this
paragraph and the following two paragraphs appear in all copies.

IN NO EVENT SHALL THE UNIVERSITY OF CALIFORNIA BE LIABLE TO ANY PARTY FOR
DIRECT, INDIRECT, SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES, INCLUDING
LOST PROFITS, ARISING OUT OF THE USE OF THIS SOFTWARE AND ITS
DOCUMENTATION, EVEN IF THE UNIVERSITY OF CALIFORNIA HAS BEEN ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.

THE UNIVERSITY OF CALIFORNIA SPECIFICALLY DISCLAIMS ANY WARRANTIES,
INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY
AND FITNESS FOR A PARTICULAR PURPOSE. THE SOFTWARE PROVIDED HEREUNDER IS
ON AN "AS IS" BASIS, AND THE UNIVERSITY OF CALIFORNIA HAS NO OBLIGATIONS TO
PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR MODIFICATIONS.
```

pgvector 的版权行为：`Copyright (c) 2021 Andrew Kane`（同一 PostgreSQL
License 文本）。

## 2. Rust 依赖

第三方 crates 的许可证经 `cargo deny check licenses`（配置见 `deny.toml`）
在 CI 中校验，当前状态：**licenses ok**。直接依赖的清单与版本以
`Cargo.lock` 为准；全部依赖的许可证均落在 `deny.toml` 的 allow 列表内。

当前 allow 列表中唯一非 OSI 列表项为 `bzip2-1.0.6`
（`libbz2-rs-sys`）：bzip2 原版许可，允许商用/修改/再分发，仅要求保留
版权与免责声明。

## 3. 其他语料

- `corpus/pks-native/`：本项目自研语料（Apache-2.0，同主体代码）。
- 其他外部语料（MySQL MTR、TiDB MTR、DuckDB SLT、SQLite SLT）**不随本仓
  分发**，由私有语料库在测试运行时提供；本仓不包含其副本（守卫见
  `scripts/check-corpus-allowlist.sh` 与 `.github/workflows/corpus-allowlist-guard.yml`）。
