CREATE TABLE tbl (
	price INTEGER,
	amount_sold AS (price),
	CHECK (amount_sold > price)
);
----
<REGEX>:.*Binder Error.*Constraints on generated columns.*