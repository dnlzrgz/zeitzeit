-- Single-line names should have no control characters.
ALTER TABLE users
    ADD CONSTRAINT users_display_name_no_control_chars
    CHECK (display_name !~ '[\x01-\x1f\x7f-\x9f]');

ALTER TABLE projects
    ADD CONSTRAINT projects_name_no_control_chars
    CHECK (name !~ '[\x01-\x1f\x7f-\x9f]');

ALTER TABLE tags
    ADD CONSTRAINT tags_name_no_control_chars
    CHECK (name !~ '[\x01-\x1f\x7f-\x9f]');

-- Tab and newline are the only control characters allowed.
ALTER TABLE time_entries
    ADD CONSTRAINT time_entries_description_no_control_chars
    CHECK (description !~ '[\x01-\x08\x0b-\x1f\x7f-\x9f]'),
    ADD CONSTRAINT time_entries_description_trimmed
    CHECK (description = btrim(description, E' \t\n')),
    ADD CONSTRAINT time_entries_description_length
    CHECK (length(description) <= 3000);
