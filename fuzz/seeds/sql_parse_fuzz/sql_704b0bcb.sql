SELECT date_add('1900-01-01 00:00:00+00'::TIMESTAMPTZ, INTERVAL (-2147483648) MONTH);
----
<REGEX>:.*(out of range|overflow|13 month calendars).*