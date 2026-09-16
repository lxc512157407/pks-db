select * from read_json_objects('{DATA_DIR}/json/unterminated_quotes.ndjson')
----
Invalid Input Error: Malformed JSON