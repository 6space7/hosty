CREATE TABLE notification_channels (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('email','slack','discord','telegram','webhook')),
  name TEXT NOT NULL,
  config_enc TEXT NOT NULL,        -- addresses and credentials, JSON
  events TEXT NOT NULL,            -- JSON array, see notify::EVENTS
  enabled INTEGER NOT NULL DEFAULT 1,
  last_sent_at INTEGER,
  last_error TEXT,
  created_at INTEGER NOT NULL
);
