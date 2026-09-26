CREATE TABLE blob_lists AS
SELECT [lpad(i::VARCHAR, 4, '0')::BLOB] AS l
FROM range(6144) tbl(i)