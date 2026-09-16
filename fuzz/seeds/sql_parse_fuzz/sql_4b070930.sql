INSERT INTO returning_agg_target VALUES (1), (2) RETURNING sum(a);
----
<REGEX>:Binder Error.*[Aa]ggregate.*