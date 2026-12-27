ALTER TABLE users ADD COLUMN totp_enc TEXT;            -- set once two-factor sign-in is on
ALTER TABLE users ADD COLUMN totp_pending_enc TEXT;    -- shown to the user, not confirmed yet
ALTER TABLE users ADD COLUMN totp_step INTEGER NOT NULL DEFAULT 0;  -- last code used, so none works twice
ALTER TABLE users ADD COLUMN recovery_codes TEXT NOT NULL DEFAULT '[]';  -- JSON array of hashes
