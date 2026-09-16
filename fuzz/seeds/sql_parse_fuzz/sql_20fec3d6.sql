create table t2 as select '1'::VARIANT v;
----
Invalid Input Error: VARIANT columns are not supported in storage versions prior to v1.5.0