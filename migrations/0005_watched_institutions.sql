-- Institutions you're waiting on, so Coverage can show them as "Not linked"
-- until they come through. Anything that syncs is listed without being here.
CREATE TABLE watched_institutions (
    id bigserial PRIMARY KEY,
    name text NOT NULL CHECK (char_length(btrim(name)) BETWEEN 1 AND 100),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX watched_institutions_name_idx ON watched_institutions (lower(btrim(name)));
