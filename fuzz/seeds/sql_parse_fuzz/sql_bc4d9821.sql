WITH
	cte_5 AS (
		SELECT sIdx FROM t_4 ANTI JOIN t_3 USING (sIdx)
	),
	cte_6 AS MATERIALIZED (
		SELECT
			COALESCE(cte_5.sIdx, t_1.sIdx) AS sIdx,
			COALESCE(t_1.fIdx, cte_5.sIdx::VARCHAR) AS fIdx,
		FROM cte_5 FULL JOIN t_1 USING (sIdx)
	),
	cte_7 AS (
		SELECT t_5.sIdx, FROM t_5
		WHERE sIdx IN (SELECT sIdx FROM cte_6)
	)
SELECT fIdx, FROM cte_6 JOIN cte_7 USING (sIdx) ORDER BY fIdx