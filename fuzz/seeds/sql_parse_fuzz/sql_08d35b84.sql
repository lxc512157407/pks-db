SELECT ST_AsText(geometry) FROM read_json('data/json/geojson/malformed.geojsonl');
----
<REGEX>:.*must contain only numbers.*