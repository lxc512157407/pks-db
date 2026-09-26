CREATE TABLE unit2 (
	price INTEGER,
	amount_sold INTEGER,
	total_profit AS (price / amount_sold),
	profit_total AS (unit2.price * unit2.amount_sold)
);
----