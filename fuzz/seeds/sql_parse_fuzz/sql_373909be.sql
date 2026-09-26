SELECT 1 FROM u q FULL OUTER JOIN p t NEAREST 1 BY DISTANCE array_distance(q.e, t.e)
----
NEAREST BY only supports INNER and LEFT OUTER joins, not FULL