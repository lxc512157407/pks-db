ALTER TABLE cities
ALTER COLUMN prices SET DATA TYPE INTEGER[] USING
	list_filter(cities.prices, price -> price < 100)