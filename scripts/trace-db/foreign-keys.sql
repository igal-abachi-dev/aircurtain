SELECT CASE
    WHEN count(*) = 0 THEN 'OK foreign_key_check'
    ELSE printf('FAIL foreign_key_check: %d violation(s)', count(*))
END
FROM pragma_foreign_key_check;
