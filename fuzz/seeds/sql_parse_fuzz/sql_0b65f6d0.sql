unpivot (select 42 as col1, 'woot' as col2)
    on (col1 + (SELECT col1))::VARCHAR, col2;
----
<REGEX>:.*Binder Error.*UNPIVOT list cannot contain subqueries.*