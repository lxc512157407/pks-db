CREATE UNIQUE INDEX idx ON duplicate_id(id, id2);
----
Constraint Error: Data contains duplicates on indexed column(s)