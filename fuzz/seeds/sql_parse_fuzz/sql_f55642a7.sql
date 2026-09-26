select variant_keys({'a': 1}::VARIANT, [1]);
----
<REGEX>:.*No function matches the given name and argument types 'variant_keys\(VARIANT, INTEGER\[\]\)'.*