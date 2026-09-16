explain
SELECT count(*), max(n) 
FROM (
	select sym NOT IN ('10', '11', '12') AS n
	FROM quote
	WHERE n IS NOT NULL
) tbl