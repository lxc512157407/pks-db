SELECT ST_AsText(geometry), name, pop, area
FROM read_json('data/json/geojson/features.geojson')