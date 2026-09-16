INSERT INTO returning_window_target VALUES (1), (2)
RETURNING row_number() OVER (ORDER BY a), a;
----
<REGEX>:Binder Error:.*Window functions are not supported here.*