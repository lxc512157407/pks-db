SELECT col1+1, col1+42 FROM another_T GROUP BY col1+1;
----
<REGEX>:.*Binder Error.*must be part of an aggregate function.*