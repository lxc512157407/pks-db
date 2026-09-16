SELECT vertex_extract('POINT(1 2)'::GEOMETRY, 'w');
----
<REGEX>:Binder Error:.*invalid vertex argument.*