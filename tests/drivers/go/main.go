// PKS-DB pgwire 的 Go（lib/pq）官方生态驱动 E2E。
//
// plan41 §11.2 差距 4 / #22 第三台阶：psycopg3（Python）+ pgjdbc（Java）
// 之后，lib/pq 是 Go 生态经典 PostgreSQL 驱动（database/sql 标准接口，
// pgx 之外的默认选择）。
//
// 覆盖（与 psycopg/jdbc 版同构五面）：
//   1. 连接 + cleartext 认证（sql.Open + Ping）
//   2. SELECT 回读 + 类型往返（int/float/text/bool/null）
//   3. 参数化 SELECT（$1 占位符 → extended 协议）
//   4. 错误恢复（坏 SQL 后连接池存活性——database/sql 连接复用）
//   5. 聚合 + 过滤（count/sum/avg 的 database/sql 解码）
//
// 运行方式：tests/go_e2e_tests.rs 起 pgwire server 后调
// go run . <port> <api_key>（exit 0 = 全绿；stdout 分段 OK 标记）。
package main

import (
	"database/sql"
	"fmt"
	"os"

	_ "github.com/lib/pq"
)

func main() {
	port := os.Args[1]
	key := os.Args[2]

	// 面 1：连接 + 认证
	db, err := sql.Open("postgres", fmt.Sprintf("host=127.0.0.1 port=%s dbname=pks user=pks password=%s sslmode=disable", port, key))
	must(err, "open")
	defer db.Close()
	must(db.Ping(), "ping/认证")
	fmt.Println("CONN_OK")

	// 面 2：类型往返（含 NULL）
	rows, err := db.Query("SELECT id, name, score, active FROM _go_e2e ORDER BY id")
	must(err, "query all")
	type rec struct {
		id                       int64
		name                     sql.NullString
		score                    sql.NullFloat64
		active                   sql.NullBool
		nameValid, scoreValid    bool
		activeValid              bool
	}
	var got []rec
	for rows.Next() {
		var r rec
		must(rows.Scan(&r.id, &r.name, &r.score, &r.active), "scan")
		r.nameValid = r.name.Valid
		r.scoreValid = r.score.Valid
		r.activeValid = r.active.Valid
		got = append(got, r)
	}
	must(rows.Err(), "rows err")
	if len(got) != 4 {
		fail(fmt.Sprintf("期望 4 行得到 %d", len(got)))
	}
	if got[0].id != 1 || got[0].name.String != "alpha" || got[0].score.Float64 != 1.5 || !got[0].active.Bool {
		fail(fmt.Sprintf("row0 异常: %+v", got[0]))
	}
	if got[1].name.String != "beta" || got[1].active.Bool {
		fail(fmt.Sprintf("row1 异常: %+v", got[1]))
	}
	if got[2].nameValid || got[2].scoreValid || got[2].activeValid {
		fail(fmt.Sprintf("row3 应全 NULL: %+v", got[2]))
	}
	if got[3].name.String != "delta" || got[3].score.Float64 != -0.125 {
		fail(fmt.Sprintf("row3 负浮点异常: %+v", got[3]))
	}
	fmt.Println("ROWS_OK")

	// 面 3：参数化 SELECT（$1 → extended 协议）
	var name string
	var score float64
	err = db.QueryRow("SELECT name, score FROM _go_e2e WHERE id = $1", 1).Scan(&name, &score)
	must(err, "param query")
	if name != "alpha" || score != 1.5 {
		fail(fmt.Sprintf("param 读回异常: %s %v", name, score))
	}
	// 复用同语句不同参（驱动层 prepared 复用）
	err = db.QueryRow("SELECT name, score FROM _go_e2e WHERE id = $1", 4).Scan(&name, &score)
	must(err, "param reuse")
	if name != "delta" || score != -0.125 {
		fail(fmt.Sprintf("param 复用异常: %s %v", name, score))
	}
	fmt.Println("PARAM_OK")

	// 面 4：错误恢复（坏 SQL 后同池连接存活）
	func() {
		defer func() { recover() }()
		_, _ = db.Query("SELECT * FROM _no_such_table_xyz")
	}()
	// database/sql 池内连接必须仍可用
	var n int64
	err = db.QueryRow("SELECT count(*) FROM _go_e2e").Scan(&n)
	must(err, "recovery query")
	if n != 4 {
		fail(fmt.Sprintf("错误恢复后回读 %d", n))
	}
	fmt.Println("RECOVERY_OK")

	// 面 5：聚合 + 过滤
	var cnt int64
	var sum, avg float64
	err = db.QueryRow("SELECT count(*), sum(score), avg(score) FROM _go_e2e WHERE id <= 2").Scan(&cnt, &sum, &avg)
	must(err, "agg query")
	if cnt != 2 || sum != 4.25 || avg != 2.125 {
		fail(fmt.Sprintf("聚合异常: cnt=%d sum=%v avg=%v", cnt, sum, avg))
	}
	fmt.Println("AGG_OK")

	fmt.Println("ALL_OK")
}

func must(err error, tag string) {
	if err != nil {
		fmt.Fprintf(os.Stderr, "FAIL[%s]: %v\n", tag, err)
		os.Exit(1)
	}
}

func fail(msg string) {
	fmt.Fprintln(os.Stderr, "FAIL:", msg)
	os.Exit(1)
}
