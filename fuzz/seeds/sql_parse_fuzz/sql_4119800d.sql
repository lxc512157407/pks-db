ALTER TABLE i_do_not_exist ADD PRIMARY KEY (i, j)
----
<REGEX>:Catalog Error.*Table with name i_do_not_exist does not exist!.*