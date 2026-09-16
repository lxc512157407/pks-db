ALTER TABLE test RENAME COLUMN s.element TO not_element
----
Catalog Error: Cannot rename field "element" from column "s" - can only rename fields inside a struct