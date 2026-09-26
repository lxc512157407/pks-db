alter table t3 add column v VARIANT;
----
Invalid Input Error: VARIANT columns are not supported in storage versions prior to v1.5.0