SELECT CAST(k AS TINYINT) AS x FROM tint ORDER BY x NULLS LAST LIMIT 5;
----
<REGEX>:.*Conversion Error.*out of range for the destination type INT8.*