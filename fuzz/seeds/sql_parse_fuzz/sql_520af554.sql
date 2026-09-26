SELECT * FROM create_external_resource('stuck@local', poll_interval_seconds := 9223372036854775807);
----
<REGEX>:.*'poll_interval_seconds' must be between 1 and 2592000.*