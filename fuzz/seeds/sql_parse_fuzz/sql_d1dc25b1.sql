select json_transform_strict('{}', '{"a":"UBIGINT"}')
----
<REGEX>:.*Invalid Input Error.*does not have key.*