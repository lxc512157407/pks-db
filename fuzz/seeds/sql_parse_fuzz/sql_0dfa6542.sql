SELECT schema_name, parent_schema FROM duckdb_schemas()
WHERE schema_name IN ('parent','child','grandchild','gc1','gc2','sibling') ORDER BY schema_name