-- A GitHub App this instance created for itself. Each installation of it is one git connection.
CREATE TABLE github_apps (
  id TEXT PRIMARY KEY,
  app_id INTEGER NOT NULL,         -- GitHub's id, the issuer of our tokens
  slug TEXT NOT NULL,
  name TEXT NOT NULL,
  owner TEXT NOT NULL,             -- account or organization the app belongs to
  owner_is_org INTEGER NOT NULL DEFAULT 0,
  base_url TEXT NOT NULL,          -- as in git_connections
  html_url TEXT NOT NULL,          -- the app's public page
  private_key_enc TEXT NOT NULL,
  webhook_secret_enc TEXT NOT NULL,
  webhooks INTEGER NOT NULL,       -- whether GitHub could reach this instance when the app was made
  created_at INTEGER NOT NULL
);
ALTER TABLE git_connections ADD COLUMN app_id TEXT REFERENCES github_apps(id) ON DELETE CASCADE;
ALTER TABLE git_connections ADD COLUMN installation_id INTEGER;
ALTER TABLE git_connections ADD COLUMN manage_url TEXT;
CREATE UNIQUE INDEX git_connections_installation ON git_connections (app_id, installation_id);
