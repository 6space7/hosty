//! Managed database engines. Each is an ordinary image plus the knowledge Hosty needs to
//! configure, probe, connect to, dump and restore it.
use crate::util::random;
use std::collections::BTreeMap;

pub struct Engine {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub image: &'static str,
    /// Supported tags, newest first; the first is the default
    pub versions: &'static [&'static str],
    pub port: u16,
    pub mount: &'static str,
    pub command: Option<&'static str>,
    /// Exits 0 when the server accepts authenticated work
    pub health: &'static str,
    /// Logical dump to stdout and its counterpart reading stdin. Without one, volumes are archived.
    pub dump: Option<(&'static str, &'static str, &'static str)>,
    /// Makes a volume archive consistent
    pub before_archive: Option<&'static str>,
}

pub const ENGINES: &[Engine] = &[
    Engine {
        id: "postgres",
        name: "PostgreSQL",
        description: "Relational database for most applications",
        image: "postgres",
        versions: &["18-alpine", "17-alpine", "16-alpine", "15-alpine"],
        port: 5432,
        mount: "/var/lib/postgresql",
        command: None,
        health: r#"pg_isready -q -h 127.0.0.1 -U "$POSTGRES_USER" -d "$POSTGRES_DB""#,
        dump: Some((
            r#"pg_dump -U "$POSTGRES_USER" -d "$POSTGRES_DB" -Fc"#,
            r#"pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --clean --if-exists --no-owner --single-transaction"#,
            "dump",
        )),
        before_archive: None,
    },
    Engine {
        id: "mysql",
        name: "MySQL",
        description: "Widely supported relational database",
        image: "mysql",
        versions: &["8.4", "8.0"],
        port: 3306,
        mount: "/var/lib/mysql",
        command: None,
        health: r#"MYSQL_PWD="$MYSQL_ROOT_PASSWORD" mysql -h127.0.0.1 -uroot -e 'SELECT 1'"#,
        dump: Some((
            r#"set -o pipefail; MYSQL_PWD="$MYSQL_ROOT_PASSWORD" mysqldump -uroot --single-transaction --routines --triggers --no-tablespaces "$MYSQL_DATABASE" | gzip"#,
            r#"set -o pipefail; gunzip -c | MYSQL_PWD="$MYSQL_ROOT_PASSWORD" mysql -uroot "$MYSQL_DATABASE""#,
            "sql.gz",
        )),
        before_archive: None,
    },
    Engine {
        id: "mariadb",
        name: "MariaDB",
        description: "Community fork of MySQL with a smaller footprint",
        image: "mariadb",
        versions: &["11.8", "11.4", "10.11"],
        port: 3306,
        mount: "/var/lib/mysql",
        command: None,
        health: r#"MYSQL_PWD="$MARIADB_ROOT_PASSWORD" mariadb -h127.0.0.1 -uroot -e 'SELECT 1'"#,
        dump: Some((
            r#"set -o pipefail; MYSQL_PWD="$MARIADB_ROOT_PASSWORD" mariadb-dump -uroot --single-transaction --routines --triggers "$MARIADB_DATABASE" | gzip"#,
            r#"set -o pipefail; gunzip -c | MYSQL_PWD="$MARIADB_ROOT_PASSWORD" mariadb -uroot "$MARIADB_DATABASE""#,
            "sql.gz",
        )),
        before_archive: None,
    },
    Engine {
        id: "redis",
        name: "Redis",
        description: "In-memory cache, queue and data store",
        image: "redis",
        versions: &["8-alpine", "7-alpine"],
        port: 6379,
        mount: "/data",
        command: Some(r#"exec redis-server --appendonly yes --requirepass "$REDIS_PASSWORD""#),
        health: r#"REDISCLI_AUTH="$REDIS_PASSWORD" redis-cli ping | grep -q PONG"#,
        dump: None,
        before_archive: Some(r#"REDISCLI_AUTH="$REDIS_PASSWORD" redis-cli SAVE"#),
    },
    Engine {
        id: "valkey",
        name: "Valkey",
        description: "Open-source, Redis-compatible data store",
        image: "valkey/valkey",
        versions: &["8-alpine", "7-alpine"],
        port: 6379,
        mount: "/data",
        command: Some(r#"exec valkey-server --appendonly yes --requirepass "$REDIS_PASSWORD""#),
        health: r#"REDISCLI_AUTH="$REDIS_PASSWORD" valkey-cli ping | grep -q PONG"#,
        dump: None,
        before_archive: Some(r#"REDISCLI_AUTH="$REDIS_PASSWORD" valkey-cli SAVE"#),
    },
    Engine {
        id: "mongodb",
        name: "MongoDB",
        description: "Document database",
        image: "mongo",
        versions: &["8.0", "7.0"],
        port: 27017,
        mount: "/data/db",
        command: None,
        health: r#"mongosh --quiet -u "$MONGO_INITDB_ROOT_USERNAME" -p "$MONGO_INITDB_ROOT_PASSWORD" --eval 'db.runCommand({ping:1}).ok' | grep -q 1"#,
        dump: Some((
            r#"mongodump --quiet --archive --gzip -u "$MONGO_INITDB_ROOT_USERNAME" -p "$MONGO_INITDB_ROOT_PASSWORD" --authenticationDatabase admin"#,
            r#"mongorestore --quiet --archive --gzip --drop -u "$MONGO_INITDB_ROOT_USERNAME" -p "$MONGO_INITDB_ROOT_PASSWORD" --authenticationDatabase admin"#,
            "archive.gz",
        )),
        before_archive: None,
    },
];

pub fn find(id: &str) -> Option<&'static Engine> {
    ENGINES.iter().find(|e| e.id == id)
}

impl Engine {
    /// PostgreSQL 18 moved its data directory one level up.
    pub fn mount_for(&self, version: &str) -> &'static str {
        let major: u32 = version
            .split(['.', '-'])
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(u32::MAX);
        if self.id == "postgres" && major < 18 {
            "/var/lib/postgresql/data"
        } else {
            self.mount
        }
    }

    /// Generated credentials, stored as ordinary (encrypted) service variables.
    pub fn credentials(&self) -> Vec<(&'static str, String)> {
        let pw = || random(28);
        match self.id {
            "postgres" => vec![
                ("POSTGRES_USER", "app".into()),
                ("POSTGRES_PASSWORD", pw()),
                ("POSTGRES_DB", "app".into()),
            ],
            "mysql" => vec![
                ("MYSQL_USER", "app".into()),
                ("MYSQL_PASSWORD", pw()),
                ("MYSQL_DATABASE", "app".into()),
                ("MYSQL_ROOT_PASSWORD", pw()),
            ],
            "mariadb" => vec![
                ("MARIADB_USER", "app".into()),
                ("MARIADB_PASSWORD", pw()),
                ("MARIADB_DATABASE", "app".into()),
                ("MARIADB_ROOT_PASSWORD", pw()),
            ],
            "mongodb" => vec![
                ("MONGO_INITDB_ROOT_USERNAME", "app".into()),
                ("MONGO_INITDB_ROOT_PASSWORD", pw()),
            ],
            _ => vec![("REDIS_PASSWORD", pw())],
        }
    }

    pub fn url(&self, vars: &BTreeMap<String, String>, host: &str, port: u16) -> String {
        let v = |k: &str| vars.get(k).map(String::as_str).unwrap_or_default();
        match self.id {
            "postgres" => format!(
                "postgresql://{}:{}@{host}:{port}/{}",
                v("POSTGRES_USER"),
                v("POSTGRES_PASSWORD"),
                v("POSTGRES_DB")
            ),
            "mysql" => format!(
                "mysql://{}:{}@{host}:{port}/{}",
                v("MYSQL_USER"),
                v("MYSQL_PASSWORD"),
                v("MYSQL_DATABASE")
            ),
            "mariadb" => format!(
                "mysql://{}:{}@{host}:{port}/{}",
                v("MARIADB_USER"),
                v("MARIADB_PASSWORD"),
                v("MARIADB_DATABASE")
            ),
            "mongodb" => {
                format!(
                    "mongodb://{}:{}@{host}:{port}/?authSource=admin",
                    v("MONGO_INITDB_ROOT_USERNAME"),
                    v("MONGO_INITDB_ROOT_PASSWORD")
                )
            }
            _ => format!("redis://default:{}@{host}:{port}", v("REDIS_PASSWORD")),
        }
    }

    /// Name applications conventionally expect the connection string under.
    pub fn url_key(&self) -> &'static str {
        match self.id {
            "redis" | "valkey" => "REDIS_URL",
            "mongodb" => "MONGODB_URL",
            _ => "DATABASE_URL",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_mounts() {
        let pg = find("postgres").unwrap();
        let vars = [
            ("POSTGRES_USER", "u"),
            ("POSTGRES_PASSWORD", "p"),
            ("POSTGRES_DB", "d"),
        ];
        let vars = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(pg.url(&vars, "db", 5432), "postgresql://u:p@db:5432/d");
        assert_eq!(pg.mount_for("17-alpine"), "/var/lib/postgresql/data");
        assert_eq!(pg.mount_for("18-alpine"), "/var/lib/postgresql");
    }
}
