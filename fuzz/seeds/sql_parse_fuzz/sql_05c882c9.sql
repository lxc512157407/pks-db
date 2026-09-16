CREATE TABLE t0 (i INT, CONSTRAINT any_constraint UNIQUE USING INDEX any_non_existed_index);
----
<REGEX>:(.*UNIQUE USING INDEX is not supported.*|.*syntax error at or near "USING".*)