SELECT struct_insert(123, a := 1);
----
<REGEX>:Invalid Input Error.*The first argument to struct_insert must be a STRUCT.*