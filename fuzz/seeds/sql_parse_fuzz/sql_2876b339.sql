SELECT
	v.trim('><') AS trim_inequality,
	trim_inequality.replace('%', '') AS only_alphabet,
	only_alphabet.lower() AS lower
FROM varchars