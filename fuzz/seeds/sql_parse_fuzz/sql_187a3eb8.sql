ALTER TABLE departments RENAME TO old_departments
----
Dependency Error: Cannot alter entry "departments" because there are entries that depend on it.