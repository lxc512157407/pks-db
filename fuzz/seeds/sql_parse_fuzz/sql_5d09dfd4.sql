SELECT {FUNC}(arg, val, -1) FROM t1;
----
Invalid Input Error: Invalid input for arg_min/arg_max: n value must be > 0