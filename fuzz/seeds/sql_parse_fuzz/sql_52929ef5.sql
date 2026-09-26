INSERT INTO db.t VALUES
	(repeat('a', 80) || 'gath', repeat('b', 80) || 'tail',
	 repeat('a', 80) || 'gath' || repeat('b', 80) || 'tail', 100),
	(repeat('a', 80) || 'gate', repeat('b', 80) || 'taih',
	 repeat('a', 80) || 'gate' || repeat('b', 80) || 'taih', 101)