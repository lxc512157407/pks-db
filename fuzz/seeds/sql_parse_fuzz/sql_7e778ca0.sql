SELECT message.split(': ')[2]::INTEGER FROM duckdb_logs
where
	message.starts_with('ColumnDataCheckpointer FinalAnalyze') and
	message.contains('test_roaring') and
	message.contains('VALIDITY') and
	message.contains('ROARING')