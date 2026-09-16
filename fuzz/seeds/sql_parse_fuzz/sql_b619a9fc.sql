CREATE TABLE cte_parallel_short AS
WITH t AS MATERIALIZED (
	SELECT i FROM range(1000) tbl(i)
	UNION ALL
	SELECT i + 1000 AS i FROM range(1000) tbl(i)
)
SELECT i FROM t