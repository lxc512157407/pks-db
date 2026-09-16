SELECT '{"type":"Point","coordinates":["a","b"]}'::JSON::GEOMETRY;
----
<REGEX>:.*must contain only numbers.*