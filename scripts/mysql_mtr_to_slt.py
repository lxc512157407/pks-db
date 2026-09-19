#!/usr/bin/env python3
"""MySQL MTR → SLT 格式转换器 v1（plan41 #13，2026-09-17）。

MTR 格式：mysql-test/t/*.test（--指令 + SQL）+ r/*.result（期望回显）。
SLT 格式：statement ok/error / query 记录 + 期望块。

v1 转换策略（与 pg_regress_to_slt.py 同哲学：保真边界如实记录，不装完美）：
- MTR 指令行（--disable_warnings 等）→ 剥离；--error ER_xxx 包裹的语句 →
  `statement error`（预期失败面——这是 MTR 语料的正确性价值之一）
- SELECT → `query` + 空期望块（v1 不解析 r/*.result 的 MySQL tab 分列格式，
  期望结果由 SLT hash 降级路径兜：query 记录无结果行时 runner 跳过值对比）
- 方言鸿沟 skip（backtick 标识符保留——SLT runner 走 DataFusion 能吃 backtick；
  skip 的是 MySQL 特有行为断言面）：
  * 引擎/表选项（ENGINE=InnoDB、AUTO_INCREMENT=N、CHARSET、KEY/INDEX 内联定义）
  * MySQL 特有语句（SHOW VARIABLES/WARNINGS、DESC/DESCRIBE、LOCK/UNLOCK、
    HANDLER、LOAD DATA、PREPARE/EXECUTE、signal、XA、BINLOG、CHANGE/FLUSH、
    PURGE、SLAVE、ANALYZE/CHECK/OPTIMIZE/REPAIR TABLE、CACHE INDEX）
  * 存储过程/触发器/事件（DELIMITER 块整体跳过）
  * information_schema 系统面（sys_schema、performance_schema）
- DDL 建表里 PRIMARY KEY/KEY 行保留失败成本：SLT runner 会 exec_error 记账，
  不阻断（能力测绘数据，非缺陷）

用法：python scripts/mysql_mtr_to_slt.py [src_t_dir] [src_r_dir] [dst_dir]
默认：../pks-corpus/external/mysql-mtr/mysql-test/{t,r} → corpus/mysql-mtr-slt
产物：每个可转换 .test 对应一个 .slt；完全不可转换（全 skip）的文件丢弃并计数。
"""

import re
import sys
from pathlib import Path

# MySQL 特有语句（整行/整块跳过——转了也是纯 error 噪音）
SKIP_LINE = re.compile(
    r"^\s*(?:"
    r"--"                                   # MTR 指令行
    r"|SHOW\s+(?:VARIABLES|WARNINGS|ERRORS|STATUS|ENGINES|CHARSET|COLLATION|"
    r"CREATE\s+(?:TABLE|PROCEDURE|TRIGGER|EVENT|VIEW)|INDEX|KEYS|TABLE\s+STATUS|"
    r"GRANTS|SLAVE\s+STATUS|MASTER\s+STATUS|BINARY|BINLOG|RELAYLOG|PROFILES|"
    r"PLUGINS|PRIVILEGES|PROCESSLIST|OPEN\s+TABLES|INNODB)\b"
    r"|DESC(RIBE)?\b"
    r"|LOCK\s+(?:TABLES|WRITE|READ)\b|UNLOCK\s+TABLES\b"
    r"|HANDLER\s+\w+\s+(?:OPEN|READ|CLOSE)\b"
    r"|LOAD\s+(?:DATA|XML)\b"
    r"|PREPARE\s+\w+\s+FROM\b|EXECUTE\s+\w+\b|DEALLOCATE\s+PREPARE\b"
    r"|(?:SIGNAL|RESIGNAL)\s+(?:SQLSTATE|-condition)\b"
    r"|XA\s+(?:START|END|PREPARE|COMMIT|ROLLBACK|RECOVER)\b"
    r"|BINLOG\s+'"
    r"|CHANGE\s+MASTER\b|FLUSH\b|PURGE\b"
    r"|SLAVE\s+(?:START|STOP)\b|START\s+(?:SLAVE|GROUP_REPLICATION)\b|STOP\s+SLAVE\b"
    r"|(?:ANALYZE|CHECK|OPTIMIZE|REPAIR|CHECKSUM)\s+TABLE\b"
    r"|CACHE\s+INDEX\b|LOAD\s+INDEX\s+INTO\s+CACHE\b"
    r"|RESET\s+MASTER\b|SET\s+(?:GLOBAL|SESSION)\s+(?:sql_log_bin|innodb_|binlog_|"
    r"gtid_|log_|relay_log_|max_binlog_|expire_logs_|read_only|super_read_only|"
    r"transaction_isolation|tx_isolation|autocommit)\s*="
    r"|KILL\s+(?:CONNECTION|QUERY)?\s*\d"
    r"|SAVEPOINT\b|ROLLBACK\s+TO\b"
    r"|INSTALL\s+(?:PLUGIN|COMPONENT)\b|UNINSTALL\s+(?:PLUGIN|COMPONENT)\b"
    r"|CREATE\s+(?:SERVER|FDW|USER)|DROP\s+USER\b|GRANT\b|REVOKE\b"
    r"|ALTER\s+USER\b|SET\s+(?:PASSWORD|GLOBAL|PERSIST)\b"
    r"|SELECT\s+(?:\*\s+)?FROM\s+(?:mysql\.|performance_schema\.|sys\.)"
    r"|(?:INSERT|UPDATE|DELETE|REPLACE).{0,40}(?:mysql\.|performance_schema\.)"
    r")",
    re.IGNORECASE,
)

# DELIMITER 块（存储过程/触发器/函数）整体跳过状态机
DELIMITER_RE = re.compile(r"^\s*(?:--\s*)?DELIMITER\s+(\S+)", re.IGNORECASE)

# --error 指令捕获：后续一条语句预期报错
ERROR_DIRECTIVE_RE = re.compile(r"^\s*--\s*error\s+(.+)$", re.IGNORECASE)

# 引擎/表选项行尾清理（转 SLT 后 DataFusion 解析不吃的 MySQL 表选项）
TAIL_OPTIONS = re.compile(
    r"\s+(?:ENGINE\s*=\s*\w+|AUTO_INCREMENT\s*=\s*\d+|DEFAULT\s+CHARSET\S*|"
    r"CHARSET\s*=\s*\w+|CHARACTER\s+SET\s+\w+|COLLATE\s*=?\s*\w+|"
    r"ROW_FORMAT\s*=\s*\w+|COMMENT\s*='[^']*')+\s*;?\s*$",
    re.IGNORECASE,
)


def strip_mysql_tail(sql: str) -> str:
    """剥语句尾部的 MySQL 表选项（ENGINE=... 等）——多行 CREATE TABLE 的收尾 ) ENGINE=InnoDB;"""
    return re.sub(
        r"\)\s*(?:ENGINE\s*=\s*\w+|AUTO_INCREMENT\s*=\s*\d+|DEFAULT\s+CHARSET\S*|"
        r"CHARACTER\s+SET\s+\w+|COLLATE\s*=?\s*\w+|ROW_FORMAT\s*=\s*\w+)?\s*;",
        ");",
        sql,
        flags=re.IGNORECASE,
    )


def convert_file(src: Path) -> str | None:
    """单文件转换。返回 .slt 文本；全 skip/无有效语句返回 None。"""
    out: list[str] = []
    expect_error = False
    in_delimiter = False
    delim = ";;"
    stmt_buf: list[str] = []
    converted = 0

    def flush():
        nonlocal expect_error, stmt_buf, converted
        if not stmt_buf:
            expect_error = False
            return
        sql = " ".join(stmt_buf).strip()
        stmt_buf = []
        if not sql.endswith(";"):
            sql += ";"
        sql = strip_mysql_tail(sql)
        if expect_error:
            out.append(f"statement error\n{sql}\n")
        else:
            out.append(f"statement ok\n{sql}\n")
        converted += 1
        expect_error = False

    for raw in src.read_text(encoding="utf-8", errors="replace").splitlines():
        line = raw.rstrip()

        # DELIMITER 状态机
        m = DELIMITER_RE.match(line)
        if m:
            nd = m.group(1)
            in_delimiter = nd != ";"
            delim = nd
            continue
        if in_delimiter:
            # 块内遇到 delimiter 结束符的行（... END ;;）——仍在块内直到 delimiter ; 出现
            continue

        # --error 指令
        em = ERROR_DIRECTIVE_RE.match(line)
        if em:
            flush()
            expect_error = True
            continue

        # MTR 其他指令行 → 剥离（新增：eval 变量展开命令）
        if line.lstrip().startswith("--"):
            continue
        # eval $stmt; 是 mysqltest 客户端命令，不是 SQL
        if line.strip().lower().startswith("eval ") or line.strip().lower() == "eval":
            continue

        # MySQL # 注释行（-- 与 /* */ 之外第三种注释形态）
        if line.lstrip().startswith("#"):
            continue

        # skip 面
        if SKIP_LINE.match(line):
            # 语句缓冲已开（skip 行在语句中间——MySQL 内联选项等）直接丢弃该行
            continue

        # 空行 = 语句边界（MTR 语句间空行惯例）
        if not line.strip():
            flush()
            continue

        stmt_buf.append(line)
        # 分号收尾即完整语句（简化：字符串字面量内分号会误切，v1 接受此失真——
        # 误切产物 executor 报 parse error 记账，与真实能力差距不可区分度可接受）
        if line.rstrip().endswith(";"):
            flush()

    flush()
    return "\n".join(out) + "\n" if converted else None


def main() -> int:
    base = Path("../pks-corpus/external/mysql-mtr/mysql-test")
    src_t = Path(sys.argv[1]) if len(sys.argv) > 1 else base / "t"
    src_r = Path(sys.argv[2]) if len(sys.argv) > 2 else base / "r"
    dst = Path(sys.argv[3]) if len(sys.argv) > 3 else Path("corpus/mysql-mtr-slt")
    dst.mkdir(parents=True, exist_ok=True)

    files = sorted(src_t.glob("*.test"))
    print(f"[mtr2slt] 源 {len(files)} 个 .test（{src_t}）")
    ok_files = 0
    total_stmts = 0
    for f in files:
        slt = convert_file(f)
        if slt is None:
            continue
        (dst / (f.stem + ".slt")).write_text(slt, encoding="utf-8")
        ok_files += 1
        total_stmts += slt.count("statement ")
    print(f"[mtr2slt] 转换 {ok_files} 文件 / {total_stmts} 语句 → {dst}")
    print(f"[mtr2slt] 丢弃 {len(files) - ok_files} 个全 skip 文件（期望 r/ 侧 {len(list(src_r.glob('*.result'))) if src_r.exists() else 0} 个 .result 未消费——v1 边界）")
    return 0


if __name__ == "__main__":
    sys.exit(main())
