select cast(65535.5::{src} as USMALLINT)
----
can't be cast because the value is out of range for the destination type UINT16