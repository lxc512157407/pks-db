SELECT lhs.id * 10 + rhs.id
FROM nested_values lhs
JOIN nested_values rhs ON lhs.value = rhs.value
ORDER BY ALL