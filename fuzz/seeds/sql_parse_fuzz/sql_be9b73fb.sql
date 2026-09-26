SELECT l.rowid, l.a, r.rowid, r.b
FROM pair_rowid_l l
FULL OUTER JOIN pair_rowid_r r ON EXISTS (
	SELECT 1 FROM pair_rowid_s s WHERE s.a = l.a AND s.b = r.b
)
ORDER BY ALL