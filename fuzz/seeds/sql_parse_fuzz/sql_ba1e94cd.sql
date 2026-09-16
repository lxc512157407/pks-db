CREATE TABLE cte_order_empty AS
WITH t(i) AS MATERIALIZED (
	SELECT i FROM cte_order_batch WHERE false
)
SELECT i FROM t