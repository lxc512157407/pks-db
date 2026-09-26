EXPLAIN
FROM services QUALIFY max(train_number) OVER(PARTITION BY date, train_number) = 101