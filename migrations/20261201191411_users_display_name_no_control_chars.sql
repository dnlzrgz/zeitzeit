-- Display names are single-line: no control characters (Unicode Cc), matching
-- the `Name` type. The range starts at \x01 because Postgres cannot store NUL.
ALTER TABLE users
    ADD CONSTRAINT users_display_name_no_control_chars
    CHECK (display_name !~ '[\x01-\x1f\x7f-\x9f]');
