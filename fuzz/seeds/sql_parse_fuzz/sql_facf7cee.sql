SELECT partition1, partition2, LAG(col1) OVER w AS prev
FROM partitioned_tbl2
WINDOW w AS (PARTITION BY partition1, partition2 ORDER BY col1)
QUALIFY (col1 - prev) <> 6