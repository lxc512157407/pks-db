SELECT regexp_extract(s, p, i) FROM test
----
<REGEX>:.*Binder Error.*must be a constant.*