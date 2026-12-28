-- A category can be under others (Dining under both Food and Travel). It counts in full in each of them.
-- One level only: a category with a parent has none under it (kept so in web/settings/categories.rs).
CREATE TABLE category_parents (
    category_id bigint NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    parent_id bigint NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    PRIMARY KEY (category_id, parent_id),
    CHECK (category_id <> parent_id)
);
CREATE INDEX category_parents_parent_idx ON category_parents (parent_id);
-- Reserved since 0001 and never used; it could only hold one.
ALTER TABLE categories DROP COLUMN parent_id;
