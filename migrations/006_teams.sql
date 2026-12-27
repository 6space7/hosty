-- Projects without a team are visible to everyone; projects of a team only to its members.
CREATE TABLE teams (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE COLLATE NOCASE,
  created_at INTEGER NOT NULL
);
CREATE TABLE team_members (
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  role TEXT NOT NULL CHECK (role IN ('member','viewer')),
  PRIMARY KEY (team_id, user_id)
) WITHOUT ROWID;
ALTER TABLE projects ADD COLUMN team_id TEXT REFERENCES teams(id);
