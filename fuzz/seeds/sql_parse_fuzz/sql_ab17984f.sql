CREATE TABLE probe0 AS 
	SELECT range::INTEGER AS begin
	FROM range(0,10)