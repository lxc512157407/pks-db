CREATE TABLE tbl3 (
	a INTEGER,
	FOREIGN KEY (a) REFERENCES tbl2 (also_price)
);
----
<REGEX>:.*Binder Error.*Failed to create foreign key.*