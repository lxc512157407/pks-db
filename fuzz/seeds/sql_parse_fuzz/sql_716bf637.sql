ALTER TABLE test ADD COLUMN s.a.key INTEGER
----
Binder Error: Column "a" is not a struct - ALTER TABLE can only add fields to structs