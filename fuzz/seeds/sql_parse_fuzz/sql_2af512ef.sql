SELECT
   "minutes_duration"
FROM
   tbl
WHERE NOT list_sort(['first name']) = tbl."attributes"
ORDER BY ALL