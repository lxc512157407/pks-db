SELECT * FROM (
	SELECT d, DATE_PART('{partcode}', d) AS p, {partcode}(d) AS f
	FROM times
) tbl
WHERE p <> f