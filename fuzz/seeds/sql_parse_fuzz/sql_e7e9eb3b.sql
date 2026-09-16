from (
  (values (1), (2)) as t1 (a)
  cross join
  (values (3), (4)) as t2 (b)
) as t(x, y, z)
----
has 2 columns available but 3 columns specified