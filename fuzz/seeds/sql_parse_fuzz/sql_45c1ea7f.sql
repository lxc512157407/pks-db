select [
    true::UNION(
        a integer,
        c bool
    )
] as a from range(10)