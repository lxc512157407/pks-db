select t.unnest from unnest([1, 2]) t(v);
----
<REGEX>:Binder Error:.*