SELECT sub.c2
FROM (
    SELECT l.vp_rowid, r.c0, r.c1, l.c2
    FROM l
    JOIN r ON l.vp_rowid = r.vp_rowid
    WHERE NOT EXISTS (SELECT 1 FROM r rx WHERE rx.vp_rowid = l.vp_rowid AND rx.vp_rowid <> l.vp_rowid)
) sub
ORDER BY sub.vp_rowid
LIMIT 0