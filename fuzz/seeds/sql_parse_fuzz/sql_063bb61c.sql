SELECT '1 hour'::INTERVAL - INTERVAL '9223372036854775807 microseconds 1 microseconds';
----
<REGEX>:.*out of range.*