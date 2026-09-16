INSERT INTO cricket_staging
SELECT * FROM read_json('{DATA_DIR}/json/18301/*.json',
    union_by_name=true,
    filename=true
)