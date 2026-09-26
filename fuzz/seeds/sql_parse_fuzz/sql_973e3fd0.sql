SELECT g FROM read_json('{TEST_DIR}/shallow.geojsonl');
----
<REGEX>:.*nested too shallowly.*