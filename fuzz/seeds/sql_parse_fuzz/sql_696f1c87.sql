SELECT ST_GeomFromGeoJSON('{"type":"Point"}');
----
<REGEX>:.*Point requires a "coordinates" array.*