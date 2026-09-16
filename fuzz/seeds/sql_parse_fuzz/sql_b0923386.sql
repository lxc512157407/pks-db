SELECT SWITCH (1, i) FROM map_expr;
----
Binder Error: SWITCH expected a constant map for the cases