WITH RECURSIVE t(k, v) USING KEY (k) AS (
	VALUES (1, 'NaN'::DOUBLE), (2, -0e0::DOUBLE)
	UNION
	SELECT k, CASE WHEN k = 1 THEN 'NaN'::DOUBLE ELSE 0e0::DOUBLE END
	FROM t
)
SELECT count(*), count_if(isnan(v)), count_if(signbit(v)) FROM t