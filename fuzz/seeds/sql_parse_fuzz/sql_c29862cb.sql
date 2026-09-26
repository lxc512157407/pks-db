CREATE TABLE all_null_map_key AS
SELECT MAP {'k': i} AS m, NULL::VARCHAR AS key
FROM range(6144) tbl(i)