WITH d AS (DELETE FROM leak_d WHERE id = 10 RETURNING rowid)
SELECT typeof(rowid) FROM d