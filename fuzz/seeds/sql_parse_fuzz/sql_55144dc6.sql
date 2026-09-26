SELECT SUM((SELECT SUM(i))) FROM integers
----
<REGEX>:.*aggregate function calls cannot be nested.*