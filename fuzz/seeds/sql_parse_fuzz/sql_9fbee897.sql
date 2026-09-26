CREATE TABLE tbl2 (
	circular INTEGER AS (dependency),
	dependency INTEGER AS (circular)
);
----