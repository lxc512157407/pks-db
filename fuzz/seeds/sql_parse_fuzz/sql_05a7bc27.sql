SELECT l.i, r.i, r.j
FROM non_inner_l l
RIGHT JOIN non_inner_r r ON r.i IN (SELECT s.i FROM non_inner_s s WHERE s.i = r.i)
ORDER BY l.i NULLS LAST, r.i NULLS LAST, r.j NULLS LAST