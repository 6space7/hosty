-- Commands that run inside a service's container on a schedule.
CREATE TABLE tasks (
  id TEXT PRIMARY KEY,
  service_id TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  cron TEXT NOT NULL,
  command TEXT NOT NULL,
  container TEXT,                  -- compose service name; the first container when empty
  timeout INTEGER NOT NULL DEFAULT 3600,  -- seconds
  enabled INTEGER NOT NULL DEFAULT 1,
  checked_at INTEGER NOT NULL,     -- schedule evaluated up to here
  created_at INTEGER NOT NULL
);
CREATE INDEX tasks_service ON tasks (service_id);
CREATE TABLE task_runs (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  status TEXT NOT NULL CHECK (status IN ('running','ready','failed')),
  trigger TEXT NOT NULL,           -- schedule | manual
  exit_code INTEGER,
  error TEXT,
  output TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL, finished_at INTEGER
);
CREATE INDEX task_runs_task ON task_runs (task_id, created_at DESC);
