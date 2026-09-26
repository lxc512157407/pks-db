WITH RECURSIVE t(i, payload, unused) AS (
	SELECT 1, 10, repeat('x', 1000)
	UNION ALL
	(
		WITH materialized_state AS MATERIALIZED (
			SELECT i, payload, unused FROM t
		),
		union_state AS (
			SELECT * FROM materialized_state
			UNION ALL
			SELECT * FROM materialized_state WHERE false
		)
		SELECT max(i) + 1, max(payload) + 10, max(unused) || 'y'
		FROM union_state
		HAVING max(i) < 3
	)
)
SELECT i, payload FROM t ORDER BY i