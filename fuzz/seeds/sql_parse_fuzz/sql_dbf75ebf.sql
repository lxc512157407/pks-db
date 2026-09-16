SELECT 1 FROM u q JOIN p t NEAREST 0 BY DISTANCE array_distance(q.e, t.e)
----
NEAREST expects a positive integer literal, got "0"