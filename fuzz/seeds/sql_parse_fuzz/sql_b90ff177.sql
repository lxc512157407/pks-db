SELECT list_aggr(list(i), 'quantile', i) FROM range(10) tbl(i);
----
<REGEX>:.*Binder Error.*must be a constant expression.*