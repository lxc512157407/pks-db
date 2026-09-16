ALTER TABLE test ADD PRIMARY KEY (b, c);
----
<REGEX>:Binder Error.*cannot create a PRIMARY KEY on a generated column: b.*