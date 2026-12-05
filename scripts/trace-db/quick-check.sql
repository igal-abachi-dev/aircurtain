SELECT CASE
    WHEN quick_check = 'ok' THEN 'OK quick_check'
    ELSE 'FAIL quick_check: ' || quick_check
END
FROM pragma_quick_check;
