SELECT nonexistingfunction() OVER ()
----
<REGEX>:.*Catalog Error.*nonexistingfunction does not exist.*