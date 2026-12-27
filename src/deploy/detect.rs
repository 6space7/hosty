//! Recognises what a repository contains so the review step can be prefilled. Railpack makes the
//! authoritative build decisions; this only has to be fast and explainable.
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct Detection {
    pub framework: String,
    pub label: String,
    /// railpack | dockerfile | compose | unknown
    pub builder: &'static str,
    pub port: Option<u16>,
    pub build_command: Option<String>,
    pub start_command: Option<String>,
    pub dockerfile: Option<String>,
    pub compose_file: Option<String>,
    /// Keys and sample values from an example env file
    pub env: Vec<(String, String)>,
    /// Buildable subdirectories, for monorepos
    pub roots: Vec<String>,
}

/// Reads a regular file; symlinks could point outside the checkout.
fn read(dir: &Path, name: &str) -> Option<String> {
    let path = dir.join(name);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    (meta.is_file() && meta.len() < 1_000_000).then(|| std::fs::read_to_string(path).ok())?
}
fn has(dir: &Path, name: &str) -> bool {
    std::fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_file())
}

pub const COMPOSE_FILES: [&str; 4] = [
    "compose.yaml",
    "compose.yml",
    "docker-compose.yml",
    "docker-compose.yaml",
];

/// (dependency, id, label), most specific first.
const NODE: &[(&str, &str, &str)] = &[
    ("next", "nextjs", "Next.js"),
    ("nuxt", "nuxt", "Nuxt"),
    ("@remix-run/node", "remix", "Remix"),
    ("@react-router/node", "react-router", "React Router"),
    ("@sveltejs/kit", "sveltekit", "SvelteKit"),
    ("@tanstack/react-start", "tanstack-start", "TanStack Start"),
    ("astro", "astro", "Astro"),
    ("gatsby", "gatsby", "Gatsby"),
    ("@angular/core", "angular", "Angular"),
    ("@nestjs/core", "nestjs", "NestJS"),
    ("vite", "vite", "Vite"),
    ("react-scripts", "cra", "Create React App"),
    ("hono", "hono", "Hono"),
    ("fastify", "fastify", "Fastify"),
    ("express", "express", "Express"),
];
const PYTHON: &[(&str, &str, &str)] = &[
    ("django", "django", "Django"),
    ("fastapi", "fastapi", "FastAPI"),
    ("flask", "flask", "Flask"),
    ("streamlit", "streamlit", "Streamlit"),
];

fn language(dir: &Path) -> Option<Detection> {
    let found = |id: &str, label: &str| Detection {
        framework: id.into(),
        label: label.into(),
        builder: "railpack",
        ..Default::default()
    };
    if let Some(pkg) = read(dir, "package.json") {
        let pkg: Value = serde_json::from_str(&pkg).unwrap_or_default();
        let dep = |name: &str| {
            pkg["dependencies"].get(name).is_some() || pkg["devDependencies"].get(name).is_some()
        };
        let (id, label) = NODE
            .iter()
            .find(|(d, ..)| dep(d))
            .map_or(("node", "Node.js"), |(_, id, l)| (id, l));
        let manager = if has(dir, "bun.lock") || has(dir, "bun.lockb") {
            "bun"
        } else if has(dir, "pnpm-lock.yaml") {
            "pnpm"
        } else if has(dir, "yarn.lock") {
            "yarn"
        } else {
            "npm"
        };
        let mut d = found(id, label);
        let script = |name: &str| {
            pkg["scripts"][name]
                .is_string()
                .then(|| format!("{manager} run {name}"))
        };
        d.build_command = script("build");
        d.start_command = script("start");
        return Some(d);
    }
    if let Some(composer) = read(dir, "composer.json") {
        return Some(if composer.contains("laravel/framework") {
            found("laravel", "Laravel")
        } else {
            found("php", "PHP")
        });
    }
    let python = ["requirements.txt", "pyproject.toml", "Pipfile"]
        .iter()
        .filter_map(|f| read(dir, f))
        .collect::<String>()
        .to_lowercase();
    if !python.is_empty() || has(dir, "main.py") {
        let (id, label) = PYTHON
            .iter()
            .find(|(d, ..)| python.contains(d))
            .map_or(("python", "Python"), |(_, id, l)| (id, l));
        return Some(found(id, label));
    }
    if let Some(gemfile) = read(dir, "Gemfile") {
        return Some(if gemfile.contains("rails") {
            found("rails", "Ruby on Rails")
        } else {
            found("ruby", "Ruby")
        });
    }
    for (file, id, label) in [
        ("go.mod", "go", "Go"),
        ("Cargo.toml", "rust", "Rust"),
        ("mix.exs", "elixir", "Elixir"),
        ("deno.json", "deno", "Deno"),
        ("pom.xml", "java", "Java"),
        ("build.gradle", "java", "Java"),
        ("build.gradle.kts", "java", "Java"),
        ("index.php", "php", "PHP"),
        ("index.html", "static", "Static site"),
        ("Staticfile", "static", "Static site"),
    ] {
        if has(dir, file) {
            return Some(found(id, label));
        }
    }
    None
}

/// First port exposed by the final stage of a Dockerfile.
fn exposed(dockerfile: &str) -> Option<u16> {
    let last_stage = dockerfile
        .lines()
        .enumerate()
        .filter(|(_, l)| l.trim_start().to_uppercase().starts_with("FROM "))
        .last()
        .map_or(0, |(i, _)| i);
    dockerfile.lines().skip(last_stage).find_map(|l| {
        let l = l.trim();
        l.to_uppercase()
            .starts_with("EXPOSE ")
            .then(|| l[7..].trim().split(['/', ' ']).next()?.parse().ok())?
    })
}

pub fn detect(dir: &Path) -> Detection {
    let mut d = language(dir).unwrap_or_else(|| Detection {
        framework: "unknown".into(),
        label: "Not recognised".into(),
        builder: "unknown",
        ..Default::default()
    });
    if let Some(name) = COMPOSE_FILES.iter().find(|f| has(dir, f)) {
        d.compose_file = Some(name.to_string());
    }
    if let Some(text) = read(dir, "Dockerfile") {
        d.dockerfile = Some("Dockerfile".into());
        d.port = exposed(&text);
        d.builder = "dockerfile";
        if d.framework == "unknown" {
            (d.framework, d.label) = ("docker".into(), "Dockerfile".into());
        }
        // The image decides how to build and start.
        (d.build_command, d.start_command) = (None, None);
    } else if d.builder == "unknown" && d.compose_file.is_some() {
        (d.framework, d.label, d.builder) = ("compose".into(), "Docker Compose".into(), "compose");
    }
    d.env = [".env.example", ".env.sample", ".env.template"]
        .iter()
        .find_map(|f| read(dir, f))
        .map(|t| parse_env(&t))
        .unwrap_or_default();
    d.roots = roots(dir);
    d
}

fn roots(dir: &Path) -> Vec<String> {
    let subdirs = |base: &str| {
        let mut names: Vec<String> = std::fs::read_dir(dir.join(base))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.') && n != "node_modules")
            .map(|n| {
                if base.is_empty() {
                    n
                } else {
                    format!("{base}/{n}")
                }
            })
            .collect();
        names.sort();
        names
    };
    let mut candidates = subdirs("");
    candidates.extend(
        ["apps", "packages", "services"]
            .iter()
            .flat_map(|b| subdirs(b)),
    );
    candidates.retain(|c| {
        has(&dir.join(c), "Dockerfile")
            || language(&dir.join(c)).is_some_and(|l| l.framework != "static")
    });
    candidates.truncate(20);
    candidates
}

/// Parses dotenv syntax: comments, `export`, quotes and multi-line double-quoted values.
pub fn parse_env(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if line.starts_with('#') || !crate::util::valid_env_key(key) {
            continue;
        }
        let value = value.trim();
        let value = if let Some(rest) = value.strip_prefix('"') {
            let mut full = rest.to_string();
            while closing_quote(&full).is_none() {
                let Some(next) = lines.next() else { break };
                full.push('\n');
                full.push_str(next);
            }
            let end = closing_quote(&full).unwrap_or(full.len());
            full[..end]
                .replace("\\n", "\n")
                .replace("\\\"", "\"")
                .replace("\\\\", "\\")
        } else if let Some(rest) = value.strip_prefix('\'') {
            rest.split('\'').next().unwrap_or_default().into()
        } else {
            value
                .split(" #")
                .next()
                .unwrap_or_default()
                .trim_end()
                .into()
        };
        out.retain(|(k, _)| k != key);
        out.push((key.into(), value));
    }
    out
}

fn closing_quote(s: &str) -> Option<usize> {
    let mut escaped = false;
    s.char_indices().find_map(|(i, c)| {
        let hit = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        hit.then_some(i)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("hosty-detect-{}", crate::util::random(10)));
        for (name, content) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    #[test]
    fn frameworks() {
        let d = detect(&repo(&[
            (
                "package.json",
                r#"{"dependencies":{"next":"15","react":"19"},"scripts":{"build":"next build","start":"next start"}}"#,
            ),
            ("pnpm-lock.yaml", ""),
        ]));
        assert_eq!(
            (d.label.as_str(), d.builder, d.start_command.as_deref()),
            ("Next.js", "railpack", Some("pnpm run start"))
        );
        assert_eq!(
            detect(&repo(&[("requirements.txt", "Django==5\n")])).label,
            "Django"
        );
        assert_eq!(detect(&repo(&[("go.mod", "module x")])).label, "Go");
        assert_eq!(detect(&repo(&[("README.md", "")])).builder, "unknown");
        let d = detect(&repo(&[
            (
                "Dockerfile",
                "FROM a AS b\nEXPOSE 1\nFROM c\nEXPOSE 8080/tcp\n",
            ),
            ("go.mod", ""),
        ]));
        assert_eq!(
            (d.builder, d.port, d.label.as_str()),
            ("dockerfile", Some(8080), "Go")
        );
        assert_eq!(
            detect(&repo(&[("compose.yaml", "services: {}")])).builder,
            "compose"
        );
        assert_eq!(
            detect(&repo(&[
                ("apps/web/package.json", "{}"),
                ("apps/docs/README.md", "")
            ]))
            .roots,
            ["apps/web"]
        );
    }

    #[test]
    fn dotenv() {
        let env =
            parse_env("# c\nexport A=1 # note\nB=\"x\\\"y\nz\"\nC='a # b'\nbad key=1\nD=\nA=2\n");
        let want = [("B", "x\"y\nz"), ("C", "a # b"), ("D", ""), ("A", "2")];
        assert_eq!(env, want.map(|(k, v)| (k.to_string(), v.to_string())));
    }

    #[test]
    fn symlinks_are_not_followed() {
        let dir = repo(&[("README.md", "")]);
        std::os::unix::fs::symlink("/etc/os-release", dir.join(".env.example")).unwrap();
        assert!(detect(&dir).env.is_empty());
    }
}
