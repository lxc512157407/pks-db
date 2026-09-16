SELECT
	CASE WHEN stats.min::DOUBLE = expected_result.min AND stats.max::DOUBLE = expected_result.max THEN NULL ELSE {'stats': stats, 'expected_result': expected_result} END
FROM (
	SELECT STATS(EXTRACT({component} FROM i)) AS stats, (SELECT expected_result FROM expected_result WHERE component = '{component}') expected_result FROM times LIMIT 1
)