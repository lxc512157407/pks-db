SELECT struct_extract(row(), 'a')
----
<REGEX>:Binder Error.*empty struct.*