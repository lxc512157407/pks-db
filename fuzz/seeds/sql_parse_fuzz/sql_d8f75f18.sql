SELECT count(*) FROM divide_pruning WHERE i // 0 = 5;
----
<REGEX>:.*Division by zero.*