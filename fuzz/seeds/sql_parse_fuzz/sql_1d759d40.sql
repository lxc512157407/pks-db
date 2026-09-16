FROM VALUES ('CS', 'Bachelor'), ('CS', 'Bachelor'), ('CS', 'PhD'), ('Math', 'Masters') AS t(c1, c2)
SELECT list(c2) over(partition BY c1) AS "c3"
QUALIFY "c3".len() = 1