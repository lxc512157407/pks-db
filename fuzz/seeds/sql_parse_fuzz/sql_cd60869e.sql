SELECT column_name, column_type
FROM (DESCRIBE SELECT * FROM read_json('{TEST_DIR}/badcoords.geojsonl'))