SELECT constraint_text
FROM duckdb_constraints()
WHERE table_name = 'george'
  AND constraint_type = 'FOREIGN KEY'