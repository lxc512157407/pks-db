CREATE TABLE all_null_list_index AS
SELECT [i] AS l, NULL::BIGINT AS idx
FROM range(6144) tbl(i)