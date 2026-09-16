UPDATE fk_db.tbl_pk SET payload = {'v': 'new hello', 'i': [7]} WHERE i = 1;
----
<REGEX>:Constraint Error.*Violates foreign key constraint because.*