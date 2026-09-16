begin
    for ln in execute $1
    loop
        ln := regexp_replace(ln, '-?\m\d+\M', 'N', 'g')