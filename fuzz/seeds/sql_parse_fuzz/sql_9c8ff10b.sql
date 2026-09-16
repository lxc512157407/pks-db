SELECT
    rank() OVER (ORDER BY COLUMNS('^(.*)_score$') DESC) AS '\1_rank'
FROM (
    SELECT 
    	range AS math_score, 
    	100-range as reading_score
    from range(65, 100, 5)
)