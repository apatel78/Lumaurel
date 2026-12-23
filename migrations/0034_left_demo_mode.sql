-- When a passkey last let this session out of demo mode, so a request sent just before that can't lock it in again.
ALTER TABLE owner_sessions ADD COLUMN demo_left_at timestamptz;
