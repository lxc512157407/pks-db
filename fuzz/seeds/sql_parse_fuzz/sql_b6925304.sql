ALTER TABLE test ADD COLUMN s.a.not_element INTEGER
----
<REGEX>:Binder Error.*Column "a" is not a struct - ALTER TABLE can only add fields to structs.*