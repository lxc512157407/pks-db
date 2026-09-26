INSERT INTO test VALUES (1, 2, 'oops');
----
<REGEX>:Constraint Error.*Duplicate key "i: 1, j: 2" violates primary key constraint.*