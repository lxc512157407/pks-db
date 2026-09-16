CREATE TABLE v_char (
    username VARCHAR,
    status   VARCHAR,
    CHECK (length(username) >= 3),
    CHECK (status IN ('active', 'inactive'))
)