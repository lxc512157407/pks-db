CREATE TABLE tbl_comp (
	a INT,
	b VARCHAR UNIQUE,
	gen AS (2 * a),
	c INT,
	d VARCHAR,
	PRIMARY KEY (c, b))