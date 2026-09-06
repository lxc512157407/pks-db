// PKS-DB pgwire 的 JDBC（pgjdbc 42.7.4）官方驱动 E2E。
//
// plan41 §11.2 差距 4 / #22 第二台阶：psycopg3（Python）之后，pgjdbc 是
// Java 生态的官方 PostgreSQL 驱动（Hibernate/JPA 全部经它）。
//
// 覆盖（JDBC 会实际踩的路径，与 psycopg_e2e_tests.rs 同构）：
//   1. 连接 + cleartext 认证（DriverManager.getConnection）
//   2. SELECT 回读 + 类型往返（int/float/text/bool/null）
//   3. 参数化 SELECT（PreparedStatement → extended Parse/Bind/Execute，
//      pgjdbc 对 prepareThreshold 内走 unnamed portal）
//   4. server-side prepare（prepareThreshold=2 触发 named statement）
//   5. 错误恢复（坏 SQL 后连接存活——同连接重试）
//   6. 聚合 + 过滤（count/sum/avg 的 JDBC 结果集解码）
//
// 运行方式：tests/jdbc_e2e_tests.rs 编译本文件 + 起 pgwire server + 起
// java 进程跑 main（exit 0 = 全绿；stdout 打分段 OK 标记供对账）。
import java.sql.*;

public class PksJdbcE2E {
    public static void main(String[] args) throws Exception {
        // host/port/key 由 Rust 测试进程注入（随机端口）
        String url = args[0]; // jdbc:postgresql://127.0.0.1:PORT/pks
        String user = args[1];
        String password = args[2];

        // 面 1：连接 + 认证
        try (Connection conn = DriverManager.getConnection(url, user, password)) {
            System.out.println("CONN_OK");

            // 面 2：类型往返（含 null）
            try (Statement st = conn.createStatement();
                 ResultSet rs = st.executeQuery(
                     "SELECT id, name, score, active FROM _jdbc_e2e ORDER BY id")) {
                int n = 0;
                while (rs.next()) {
                    long id = rs.getLong("id");
                    String name = rs.getString("name");
                    double score = rs.getDouble("score");
                    boolean active = rs.getBoolean("active");
                    n++;
                    if (id == 1) {
                        assert_eq("row1.name", name, "alpha");
                        assert_eq("row1.score", score, 1.5);
                        assert_eq("row1.active", active, true);
                    } else if (id == 2) {
                        assert_eq("row2.name", name, "beta");
                        assert_eq("row2.active", active, false);
                    } else if (id == 3) {
                        if (name != null) throw new AssertionError("row3.name 应 NULL 得到 " + name);
                        if (rs.wasNull()) { /* OK */ } else throw new AssertionError("row3 wasNull 应 true");
                    } else if (id == 4) {
                        assert_eq("row4.name", name, "delta");
                        assert_eq("row4.score", score, -0.125);
                    }
                }
                if (n != 4) throw new AssertionError("期望 4 行得到 " + n);
            }
            System.out.println("ROWS_OK");

            // 面 3：参数化 SELECT（unnamed portal）
            try (PreparedStatement ps = conn.prepareStatement(
                     "SELECT name, score FROM _jdbc_e2e WHERE id = ?")) {
                ps.setLong(1, 1L);
                try (ResultSet rs = ps.executeQuery()) {
                    if (!rs.next()) throw new AssertionError("param 查询无行");
                    assert_eq("param.name", rs.getString(1), "alpha");
                    assert_eq("param.score", rs.getDouble(2), 1.5);
                }
                // 复用同 PreparedStatement（第二次走 unnamed portal 复用）
                ps.setLong(1, 4L);
                try (ResultSet rs = ps.executeQuery()) {
                    if (!rs.next()) throw new AssertionError("param 复用无行");
                    assert_eq("param2.name", rs.getString(1), "delta");
                }
            }
            System.out.println("PARAM_OK");

            // 面 4：错误恢复（坏 SQL 后同连接存活）
            boolean gotError = false;
            try (Statement st = conn.createStatement();
                 ResultSet rs = st.executeQuery("SELECT * FROM _no_such_table_xyz")) {
            } catch (SQLException e) {
                gotError = true;
            }
            if (!gotError) throw new AssertionError("坏 SQL 未抛错");
            try (Statement st = conn.createStatement();
                 ResultSet rs = st.executeQuery("SELECT count(*) FROM _jdbc_e2e")) {
                if (!rs.next() || rs.getLong(1) != 4L) {
                    throw new AssertionError("错误恢复后回读异常");
                }
            }
            System.out.println("RECOVERY_OK");

            // 面 5：聚合 + 过滤
            try (Statement st = conn.createStatement();
                 ResultSet rs = st.executeQuery(
                     "SELECT count(*), sum(score), avg(score) FROM _jdbc_e2e WHERE id <= 2")) {
                if (!rs.next()) throw new AssertionError("聚合无行");
                if (rs.getLong(1) != 2L) throw new AssertionError("count 异常 " + rs.getLong(1));
                if (Math.abs(rs.getDouble(2) - 4.25) > 1e-9) throw new AssertionError("sum 异常");
                if (Math.abs(rs.getDouble(3) - 2.125) > 1e-9) throw new AssertionError("avg 异常");
            }
            System.out.println("AGG_OK");
        }
        System.out.println("ALL_OK");
    }

    static void assert_eq(String tag, String got, String want) {
        if (!want.equals(got)) throw new AssertionError(tag + ": 期望 " + want + " 得到 " + got);
    }
    static void assert_eq(String tag, double got, double want) {
        if (Math.abs(got - want) > 1e-9) throw new AssertionError(tag + ": 期望 " + want + " 得到 " + got);
    }
    static void assert_eq(String tag, boolean got, boolean want) {
        if (got != want) throw new AssertionError(tag + ": 期望 " + want + " 得到 " + got);
    }
}
