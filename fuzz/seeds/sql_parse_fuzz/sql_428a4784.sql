SELECT l.i, r.i
FROM non_inner_l l
LEFT JOIN non_inner_r r ON l.i + (SELECT 1) = r.i + (SELECT 0)
ORDER BY l.i, r.i NULLS LAST