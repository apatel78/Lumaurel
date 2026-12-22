-- Which passkey opened a session, so removing a lost device's passkey signs that device out too.
-- Unknown for sessions older than this.
ALTER TABLE owner_sessions ADD COLUMN passkey_id uuid;
