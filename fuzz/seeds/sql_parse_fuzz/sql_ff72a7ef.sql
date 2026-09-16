SELECT * FROM generate_series(0,10,1) LIMIT (SELECT k FROM integers);
----
<REGEX>:.*Invalid Input Error.*out of range.*