WITH d AS (DELETE FROM dupe_d3 RETURNING rowid AS my_rid)
SELECT typeof(my_rid) FROM d