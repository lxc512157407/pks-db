INSERT INTO hero (name, secret_name, age)
VALUES
	('Captain North America', 'Esteban Rogelios', 93),
	('Rusty-Man', 'Tommy Sharp', 48),
	('Tarantula', 'Natalia Roman-on', 32),
	('Spider-Boy', 'Pedro Parqueador', 17),
	('Captain North America', 'Esteban Rogelios', 93)
ON CONFLICT (name) DO UPDATE
SET	secret_name = EXCLUDED.secret_name,
	age = EXCLUDED.age