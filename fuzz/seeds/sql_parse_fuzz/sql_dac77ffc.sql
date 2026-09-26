CREATE TABLE cte_parallel_mixed AS
WITH t AS MATERIALIZED (
	SELECT * FROM cte_parallel_left
	UNION ALL
	SELECT * FROM cte_parallel_right
)
SELECT i, (SELECT count(*) FROM t) AS total FROM t LIMIT 250000