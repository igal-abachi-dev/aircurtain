SELECT CASE
    WHEN integrity_check = 'ok' THEN 'OK integrity_check'
    ELSE 'FAIL integrity_check: ' || integrity_check
END
FROM pragma_integrity_check;
