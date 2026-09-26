SELECT CAST('2020-01-01          garbage' AS DATE)
----
<REGEX>:.*Conversion Error.*invalid date field format.*