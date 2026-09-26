SELECT partition, SUM(col1)
FROM partitioned_tbl
WHERE col2 > 100
GROUP BY partition
ORDER BY ALL