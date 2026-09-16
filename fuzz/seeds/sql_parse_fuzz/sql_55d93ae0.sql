CREATE TABLE unit (
    total_profit BOOLEAN GENERATED ALWAYS AS((SELECT 1)) VIRTUAL,
    word VARCHAR,
    price INTEGER,
    amount_sold INTEGER,
);
----
<REGEX>:.*Parser Error.*isn't allowed.*