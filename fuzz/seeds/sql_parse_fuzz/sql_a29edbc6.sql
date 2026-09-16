FROM
(
  SELECT
  ( 2::bit & 2::bit ) AS a,
  2::bit AS b,
  (a = b) AS '(a = b)',
)
SELECT a, b, a = b, "(a = b)"