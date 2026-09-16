ALTER TABLE test RENAME COLUMN s.value to anything
----
Catalog Error: Cannot rename field "value" from column "s" - can only rename fields inside a struct