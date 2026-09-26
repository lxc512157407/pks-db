alter table tbl rename column b to x;
----
Dependency Error: Cannot alter entry "tbl" because there are entries that depend on it.