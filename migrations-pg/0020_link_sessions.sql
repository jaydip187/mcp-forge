-- Sessions started by using a password link. A reset notice waits for
-- the next real sign-in (password, provider or embed), not for these.

ALTER TABLE portal_sessions ADD COLUMN from_link boolean NOT NULL DEFAULT false;
