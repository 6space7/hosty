-- All timestamps are unix milliseconds (UTC). *_enc columns are sealed with the instance master key.

CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;

CREATE TABLE users (
  id TEXT PRIMARY KEY,
  email TEXT NOT NULL UNIQUE COLLATE NOCASE,
  name TEXT NOT NULL,
  password_hash TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('admin','member','viewer')),
  created_at INTEGER NOT NULL
);
CREATE TABLE sessions (
  token_hash TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE api_tokens (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  scope TEXT NOT NULL CHECK (scope IN ('read','write')),
  created_at INTEGER NOT NULL,
  last_used_at INTEGER
);

CREATE TABLE servers (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  is_local INTEGER NOT NULL DEFAULT 0,
  host TEXT NOT NULL,              -- public address, used for DNS checks and generated domains
  ssh_port INTEGER NOT NULL DEFAULT 22,
  ssh_user TEXT NOT NULL DEFAULT 'root',
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','provisioning','online','offline')),
  status_message TEXT,
  info TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL
);

CREATE TABLE git_connections (
  id TEXT PRIMARY KEY,
  provider TEXT NOT NULL CHECK (provider IN ('github','gitlab')),
  name TEXT NOT NULL,
  base_url TEXT NOT NULL,
  token_enc TEXT NOT NULL,
  account TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE TABLE registries (
  id TEXT PRIMARY KEY,
  host TEXT NOT NULL UNIQUE,
  username TEXT NOT NULL,
  password_enc TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  slug TEXT NOT NULL UNIQUE,
  description TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL
);

CREATE TABLE services (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  server_id TEXT NOT NULL REFERENCES servers(id),
  name TEXT NOT NULL,
  slug TEXT NOT NULL,              -- also the DNS name on the project's private network
  kind TEXT NOT NULL CHECK (kind IN ('app','database','compose')),
  config TEXT NOT NULL,            -- ServiceConfig JSON
  desired_state TEXT NOT NULL DEFAULT 'running' CHECK (desired_state IN ('running','stopped','deleting')),
  active_deployment_id TEXT,
  webhook_secret_enc TEXT NOT NULL,
  webhook_id TEXT,                 -- id of the hook registered at the git provider
  created_at INTEGER NOT NULL,
  UNIQUE (project_id, slug)
);

CREATE TABLE previews (
  id TEXT PRIMARY KEY,
  service_id TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  title TEXT NOT NULL,
  branch TEXT NOT NULL,
  url TEXT,
  host TEXT,
  active_deployment_id TEXT,
  comment_id TEXT,
  created_at INTEGER NOT NULL,
  UNIQUE (service_id, number)
);

CREATE TABLE deployments (
  id TEXT PRIMARY KEY,
  service_id TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
  preview_id TEXT REFERENCES previews(id) ON DELETE CASCADE,
  status TEXT NOT NULL CHECK (status IN ('queued','building','deploying','ready','failed','canceled')),
  trigger TEXT NOT NULL,           -- manual | push | pull_request | rollback | redeploy | upload | recovery
  created_by TEXT,
  branch TEXT, commit_sha TEXT, commit_message TEXT, commit_author TEXT,
  image TEXT,                      -- immutable reference used for rollbacks
  containers TEXT NOT NULL DEFAULT '[]',
  port INTEGER,
  snapshot_enc TEXT,               -- resolved configuration and environment, for exact rollbacks
  source_deployment_id TEXT,
  error TEXT,
  created_at INTEGER NOT NULL, started_at INTEGER, finished_at INTEGER
);
CREATE INDEX deployments_service ON deployments (service_id, created_at DESC);
CREATE INDEX deployments_recent ON deployments (created_at DESC);

CREATE TABLE variables (
  id TEXT PRIMARY KEY,
  project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,  -- shared variable
  service_id TEXT REFERENCES services(id) ON DELETE CASCADE,  -- or service variable
  key TEXT NOT NULL,
  value_enc TEXT NOT NULL,
  target TEXT NOT NULL DEFAULT 'all' CHECK (target IN ('all','production','preview')),
  updated_at INTEGER NOT NULL,
  CHECK ((project_id IS NULL) <> (service_id IS NULL))
);
CREATE UNIQUE INDEX variables_unique ON variables (coalesce(project_id, service_id), key, target);

CREATE TABLE volumes (
  id TEXT PRIMARY KEY,
  service_id TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
  name TEXT NOT NULL UNIQUE,       -- docker volume name
  mount_path TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  UNIQUE (service_id, mount_path)
);

CREATE TABLE domains (
  id TEXT PRIMARY KEY,
  service_id TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
  host TEXT NOT NULL UNIQUE COLLATE NOCASE,
  tls TEXT NOT NULL DEFAULT 'auto' CHECK (tls IN ('auto','internal','off')),
  redirect_to TEXT,
  target_service TEXT,             -- compose service name
  target_port INTEGER,
  generated INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL
);

CREATE TABLE backup_destinations (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  endpoint TEXT NOT NULL,
  region TEXT NOT NULL,
  bucket TEXT NOT NULL,
  prefix TEXT NOT NULL DEFAULT '',
  access_key TEXT NOT NULL,
  secret_key_enc TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE TABLE backup_schedules (
  service_id TEXT PRIMARY KEY REFERENCES services(id) ON DELETE CASCADE,
  cron TEXT NOT NULL,
  keep INTEGER NOT NULL DEFAULT 7,
  destination_id TEXT REFERENCES backup_destinations(id) ON DELETE SET NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  last_run_at INTEGER
);
CREATE TABLE backups (
  id TEXT PRIMARY KEY,
  service_id TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
  status TEXT NOT NULL CHECK (status IN ('queued','running','ready','failed')),
  method TEXT NOT NULL,            -- dump | volume
  trigger TEXT NOT NULL,           -- manual | schedule
  file TEXT NOT NULL,
  destination_id TEXT REFERENCES backup_destinations(id) ON DELETE SET NULL,
  size INTEGER,
  sha256 TEXT,
  error TEXT,
  restored_at INTEGER,
  created_at INTEGER NOT NULL, finished_at INTEGER
);
CREATE INDEX backups_service ON backups (service_id, created_at DESC);

CREATE TABLE jobs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  lock_key TEXT NOT NULL,          -- jobs sharing a key never run concurrently
  status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued','running','done','failed')),
  attempts INTEGER NOT NULL DEFAULT 0,
  max_attempts INTEGER NOT NULL DEFAULT 1,
  run_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL, started_at INTEGER, finished_at INTEGER,
  error TEXT
);
CREATE INDEX jobs_pending ON jobs (status, run_at);

CREATE TABLE activity (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  actor TEXT NOT NULL,
  action TEXT NOT NULL,
  message TEXT NOT NULL,
  project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  service_id TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX activity_project ON activity (project_id, id DESC);

CREATE TABLE metrics (
  subject TEXT NOT NULL,           -- service or server id
  ts INTEGER NOT NULL,
  cpu REAL NOT NULL,               -- percent of one core for services, of the machine for servers
  mem INTEGER NOT NULL, mem_limit INTEGER NOT NULL,
  rx REAL NOT NULL, tx REAL NOT NULL,   -- bytes per second
  disk INTEGER NOT NULL DEFAULT 0, disk_total INTEGER NOT NULL DEFAULT 0,
  -- servers only: share of cpu spent in the kernel, load averages, disk bytes per second
  cpu_sys REAL NOT NULL DEFAULT 0, load1 REAL NOT NULL DEFAULT 0, load5 REAL NOT NULL DEFAULT 0, load15 REAL NOT NULL DEFAULT 0,
  io REAL NOT NULL DEFAULT 0,
  PRIMARY KEY (subject, ts)
) WITHOUT ROWID;
