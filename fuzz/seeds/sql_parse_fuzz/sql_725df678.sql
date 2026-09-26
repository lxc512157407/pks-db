SELECT
	filtered,
	last_element,
	pos,
	expected_result IS NOT DISTINCT FROM result as equal
from
(
	SELECT
		list_distinct(c) as filtered,
		map(filtered, range(1, len(filtered)+1)) as mymap,
		filtered[-1] as last_element,
		CASE
			WHEN last_element IS NULL
				THEN 0
			ELSE list_position(filtered, last_element)
		END as pos,
		CASE
			WHEN last_element IS NULL
				THEN NULL
			ELSE list_position(filtered, last_element)
		END as expected_result,
		mymap[last_element] as result,
	FROM test_vector_types(NULL::INT[]) t(c)
	WHERE c IS NOT NULL
)