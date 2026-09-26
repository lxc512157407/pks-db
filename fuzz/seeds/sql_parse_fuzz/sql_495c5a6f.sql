WITH RECURSIVE t(label, id, v) USING KEY (label, id, min(v)) AS (
	SELECT 'a' COLLATE nocase, 1, 2
	UNION
	SELECT upper(n.label), n.id, r.v - 1
	FROM t n JOIN recurring.t r ON r.label = n.label
	WHERE n.v > 0
)
SELECT count(*), min(lower(label)), min(v) FROM t