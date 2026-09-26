SELECT
	CASE WHEN storage.attach_load_storage_latency >= 0 THEN 'true'
	ELSE 'false' END
FROM metrics_output