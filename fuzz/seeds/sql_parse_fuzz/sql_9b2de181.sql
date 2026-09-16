SELECT a % 2, b FROM test UNION SELECT b, a % 2 AS k ORDER BY a % 2
----
<REGEX>:Binder Error:.*column.*not found.*