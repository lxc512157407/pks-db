INSERT INTO v0(x) VALUES (2) ON CONFLICT DO NOTHING;
----
<REGEX>:Binder Error.*does not have a column with name.*