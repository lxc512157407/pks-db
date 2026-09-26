COPY test4 (a,c) FROM '{TEMP_DIR}/test4.csv' (ENCODING 42);
----
<REGEX>:.*"(ENCODING|encoding)" expected an argument of type VARCHAR.*