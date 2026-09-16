CREATE TABLE indirect_subq(
	i INTEGER,
	CHECK (i > (2 * (SELECT(1))))
);
----