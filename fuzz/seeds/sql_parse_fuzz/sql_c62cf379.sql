SELECT DISTINCT parameters, parameter_types, varargs FROM duckdb_types()
WHERE type_name = 'integer'