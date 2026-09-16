SELECT
	CASE WHEN system.total_memory_allocated >= 0 THEN 'true'
	ELSE 'false' END
FROM metrics_output