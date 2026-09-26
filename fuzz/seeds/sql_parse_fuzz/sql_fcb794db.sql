SELECT count(*)
FROM phj_probe_narrow_cast p
JOIN phj_build_narrow_cast b
  ON p.k::INTEGER = b.k
----
<REGEX>:Conversion Error:.*out of range.*