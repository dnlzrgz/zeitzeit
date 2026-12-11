CREATE FUNCTION set_updated_at() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW IS DISTINCT FROM OLD THEN
        NEW.updated_at = now();
    END IF;
    RETURN NEW;
END;
$$;

-- Users
CREATE TABLE users (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    email text UNIQUE NOT NULL CHECK (
        email <> '' AND email = lower(btrim(email)) AND length(email) <= 254
    ),
    display_name text NOT NULL
        CHECK (length(display_name) BETWEEN 1 AND 254 AND display_name = btrim(display_name))
        CONSTRAINT users_display_name_no_control_chars
            CHECK (display_name !~ '[\x01-\x1f\x7f-\x9f]'),
    password_hash text NOT NULL, -- argon2id PHC string
    timezone text NOT NULL DEFAULT 'UTC', -- IANA name
    week_start smallint NOT NULL DEFAULT 1 CHECK (week_start BETWEEN 0 AND 6), -- 0 = Sunday
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Auth tokens (sessions and personal API tokens)
CREATE TABLE auth_tokens (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('session', 'api')),
    name text NOT NULL -- "laptop", "agent", etc
        CHECK (length(name) BETWEEN 1 AND 100 AND name = btrim(name))
        CONSTRAINT auth_tokens_name_no_control_chars
            CHECK (name !~ '[\x01-\x1f\x7f-\x9f]'),
    token_hash bytea NOT NULL UNIQUE, -- SHA-256 of the random token
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz, -- NULL = never
    revoked_at timestamptz,
    CHECK (expires_at IS NULL OR expires_at > created_at),
    CONSTRAINT auth_tokens_api_expiry CHECK (
        kind <> 'api'
        OR (expires_at IS NOT NULL AND expires_at <= created_at + interval '365 days')
    )
);

-- For revoking all tokens of a user and for ON DELETE CASCADE when a user is deleted.
CREATE INDEX auth_tokens_user_idx ON auth_tokens(user_id);

-- Projects
CREATE TABLE projects (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name text NOT NULL
        CHECK (length(name) BETWEEN 1 AND 200 AND name = btrim(name))
        CONSTRAINT projects_name_no_control_chars
            CHECK (name !~ '[\x01-\x1f\x7f-\x9f]'),
    archived_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (id, user_id)
);

CREATE UNIQUE INDEX projects_user_name_uq ON projects(user_id, lower(name));

-- Tags
CREATE TABLE tags (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name text NOT NULL
        CHECK (length(name) BETWEEN 1 AND 100 AND name = btrim(name))
        CONSTRAINT tags_name_no_control_chars
            CHECK (name !~ '[\x01-\x1f\x7f-\x9f]'),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (id, user_id)
);

CREATE UNIQUE INDEX tags_user_name_uq ON tags(user_id, lower(name));

-- Time entries
CREATE TABLE time_entries (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    project_id uuid,
    -- Tab and newline are the only control characters allowed.
    description text NOT NULL DEFAULT ''
        CONSTRAINT time_entries_description_no_control_chars
            CHECK (description !~ '[\x01-\x08\x0b-\x1f\x7f-\x9f]')
        CONSTRAINT time_entries_description_trimmed
            CHECK (description = btrim(description, E' \t\n'))
        CONSTRAINT time_entries_description_length
            CHECK (length(description) <= 3000),
    started_at timestamptz NOT NULL,
    stopped_at timestamptz, -- NULL = running
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (id, user_id), -- FK target for time_entry_tags

    -- Overlapping entries are allowed.
    CONSTRAINT time_entries_stopped_after_started
        CHECK (stopped_at IS NULL OR stopped_at > started_at),

    -- Project must belong to the same user.
    FOREIGN KEY (project_id, user_id) REFERENCES projects(id, user_id) ON DELETE SET NULL (project_id)
);

CREATE INDEX time_entries_user_started_idx ON time_entries(user_id, started_at);

-- For ON DELETE SET NULL when a project is deleted, and the project filter.
CREATE INDEX time_entries_project_idx ON time_entries(project_id, user_id);

-- At most one running timer per user.
CREATE UNIQUE INDEX one_running_timer_per_user ON time_entries(user_id) WHERE stopped_at IS NULL;

-- Tags on time entries
CREATE TABLE time_entry_tags (
    time_entry_id uuid NOT NULL,
    tag_id uuid NOT NULL,
    user_id uuid NOT NULL,
    PRIMARY KEY (time_entry_id, tag_id),

    FOREIGN KEY (time_entry_id, user_id) REFERENCES time_entries(id, user_id) ON DELETE CASCADE,
    FOREIGN KEY (tag_id, user_id) REFERENCES tags(id, user_id) ON DELETE CASCADE
);

-- For ON DELETE CASCADE when a tag is deleted. The primary key leads with
-- time_entry_id.
CREATE INDEX time_entry_tags_tag_idx ON time_entry_tags(tag_id, user_id);

-- updated_at triggers
CREATE TRIGGER users_set_updated_at BEFORE UPDATE ON users
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

CREATE TRIGGER auth_tokens_set_updated_at BEFORE UPDATE ON auth_tokens
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

CREATE TRIGGER projects_set_updated_at BEFORE UPDATE ON projects
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

CREATE TRIGGER tags_set_updated_at BEFORE UPDATE ON tags
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

CREATE TRIGGER time_entries_set_updated_at BEFORE UPDATE ON time_entries
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- An entry's API representation includes its tags, so a link change bumps the
-- entry. Entries are locked in id order, see the lock order in AGENTS.md. An
-- entry already written in this transaction keeps its updated_at.
CREATE FUNCTION touch_time_entries_of_changed_links() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE time_entries e SET updated_at = now()
      FROM (SELECT id FROM time_entries
             WHERE id IN (SELECT time_entry_id FROM changed_links)
               AND updated_at < now()
             ORDER BY id
               FOR UPDATE) locked
     WHERE e.id = locked.id;
    RETURN NULL;
END;
$$;

-- Transition tables are not allowed on a trigger with several events.
CREATE TRIGGER time_entry_tags_touch_entries_on_insert AFTER INSERT ON time_entry_tags
    REFERENCING NEW TABLE AS changed_links
    FOR EACH STATEMENT EXECUTE FUNCTION touch_time_entries_of_changed_links();

CREATE TRIGGER time_entry_tags_touch_entries_on_delete AFTER DELETE ON time_entry_tags
    REFERENCING OLD TABLE AS changed_links
    FOR EACH STATEMENT EXECUTE FUNCTION touch_time_entries_of_changed_links();
