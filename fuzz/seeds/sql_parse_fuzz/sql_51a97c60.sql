SELECT
  a AS a,
  a + 1 AS x,
  alias.x + 2 AS y,
  alias.y * 2 AS z
FROM (VALUES (10)) t(a)