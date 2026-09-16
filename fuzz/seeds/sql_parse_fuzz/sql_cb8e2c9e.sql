CREATE TABLE tbl (
    foo,
    bar GENERATED ALWAYS AS (foo+1)
);
----