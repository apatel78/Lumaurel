-- "Keep me signed in on this device": trusted sessions last longer (see src/auth/policy.rs).
ALTER TABLE owner_sessions ADD COLUMN trusted boolean NOT NULL DEFAULT false;
