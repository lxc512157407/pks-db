WITH RECURSIVE r(i, outgoing) AS (
	VALUES (0, 0::BIGINT)
	UNION ALL
	SELECT r.i + 1, build.outgoing
	FROM r
	JOIN (
		SELECT i AS k, count(*) OVER (PARTITION BY i % 10) AS outgoing
		FROM range(10000) t(i)
	) build ON build.k = r.i
	WHERE r.i < 3
)
SELECT max(i), max(outgoing) FROM r