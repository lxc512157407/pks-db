SELECT * FROM read_csv('{DATA_DIR}/csv/venue_pipe.csv', types={'venueseats':'INTEGER'});
----
This type was either manually set or derived from an existing table. Select a different type to correctly parse this column.