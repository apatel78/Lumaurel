-- A session that started demo mode while "Require a passkey to turn off demo mode" was on stays in demo
-- (whatever its cookies say) until a passkey is used to leave it.
ALTER TABLE owner_sessions ADD COLUMN demo_locked boolean NOT NULL DEFAULT false;
