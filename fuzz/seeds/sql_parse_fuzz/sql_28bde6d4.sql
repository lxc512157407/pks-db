SELECT
  'hi' AS s,
  alias.s || '!' AS ex
FROM (VALUES (1)) t(a)