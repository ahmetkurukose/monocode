//! Scoped capabilities (docs/native/plugins/security.md, "Scope syntax"):
//! where `fs:*` may reach, which hosts `net` may call and which programs
//! `process:run` may start. Every path is checked after resolving symlinks.

use std::path::{Component, Path, PathBuf};

use socode_plugins::capabilities::{Capability, Kind};
use socode_plugins::protocol::{ErrorCode, WireError};

/// What `${project}`, `${home}` and `${pluginData}` stand for in one call.
pub struct Roots {
    pub project: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub plugin_data: PathBuf,
}

impl Roots {
    /// `text` with a leading root token replaced; `None` when the token
    /// stands for nothing now (no project open).
    pub fn expand(&self, text: &str) -> Option<PathBuf> {
        for (token, value) in [
            ("${project}", self.project.as_ref()),
            ("${home}", self.home.as_ref()),
            ("${pluginData}", Some(&self.plugin_data)),
        ] {
            if text == token {
                return value.cloned();
            }
            if let Some(rest) = text.strip_prefix(token).and_then(|r| r.strip_prefix('/')) {
                return value.map(|v| v.join(rest));
            }
        }
        Some(PathBuf::from(text))
    }
}

pub fn denied(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::CapabilityDenied, message)
}

pub fn invalid(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::InvalidParams, message)
}

/// An absolute path without `.` or `..`, with symlinks resolved as far as
/// it exists (a file about to be created resolves through its folder).
pub fn resolve(path: &Path) -> Result<PathBuf, WireError> {
    if !path.is_absolute() {
        return Err(invalid(format!(
            "\"{}\" is not an absolute path",
            path.display()
        )));
    }
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid("paths may not contain \".\" or \"..\""));
    }
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    loop {
        match existing.canonicalize() {
            Ok(real) => {
                let mut real = real;
                for part in rest.iter().rev() {
                    real.push(part);
                }
                return Ok(real);
            }
            Err(_) => {
                let Some(name) = existing.file_name().map(|n| n.to_owned()) else {
                    return Err(invalid(format!(
                        "\"{}\" cannot be resolved",
                        path.display()
                    )));
                };
                rest.push(name);
                if !existing.pop() {
                    return Err(invalid(format!(
                        "\"{}\" cannot be resolved",
                        path.display()
                    )));
                }
            }
        }
    }
}

/// The resolved path, if one of `kind`'s scopes covers it.
pub fn check_path(
    path: &str,
    kind: Kind,
    granted: &[Capability],
    roots: &Roots,
) -> Result<PathBuf, WireError> {
    let wanted = roots
        .expand(path)
        .ok_or_else(|| invalid(format!("\"{path}\" needs an open project")))?;
    let resolved = resolve(&wanted)?;
    let covered = granted
        .iter()
        .filter(|c| c.kind == kind)
        .flat_map(|c| c.paths.iter())
        .filter_map(|scope| roots.expand(scope))
        .filter_map(|scope| resolve(&scope).ok())
        .any(|scope| resolved.starts_with(&scope));
    if covered {
        Ok(resolved)
    } else {
        Err(denied(format!(
            "{} does not cover {}",
            kind.name(),
            resolved.display()
        )))
    }
}

/// Whether a `net` scope allows `host` on `port`. A scope without a port
/// allows the scheme's default one; `*.example.com` covers its subdomains.
pub fn host_allowed(host: &str, port: u16, default_port: u16, granted: &[Capability]) -> bool {
    let host = host.to_ascii_lowercase();
    granted
        .iter()
        .filter(|c| c.kind == Kind::Net)
        .flat_map(|c| c.hosts.iter())
        .any(|scope| {
            let (name, scope_port) = match scope.rsplit_once(':') {
                Some((name, p)) => (name, p.parse::<u16>().ok()),
                None => (scope.as_str(), None),
            };
            let name_ok = match name.strip_prefix("*.") {
                Some(parent) => host.ends_with(&format!(".{parent}")),
                None => host == name,
            };
            name_ok && scope_port.unwrap_or(default_port) == port
        })
}

/// Whether `host` may use plain `http`: only `localhost` with a port the
/// scope names.
pub fn http_allowed(host: &str, port: u16, granted: &[Capability]) -> bool {
    host == "localhost"
        && granted
            .iter()
            .filter(|c| c.kind == Kind::Net)
            .flat_map(|c| c.hosts.iter())
            .any(|scope| scope == &format!("localhost:{port}"))
}

/// The program a `process:run` scope allows, as an absolute path: a scope
/// entry equal to `program`, resolved on `PATH` when it is a bare name.
pub fn program(program: &str, granted: &[Capability]) -> Result<PathBuf, WireError> {
    let listed = granted
        .iter()
        .filter(|c| c.kind == Kind::ProcessRun)
        .flat_map(|c| c.programs.iter())
        .any(|p| p == program);
    if !listed {
        return Err(denied(format!("process:run does not list \"{program}\"")));
    }
    if program.starts_with('/') {
        return Ok(PathBuf::from(program));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = crate::process::program_on_path(program, path);
    if found.is_absolute() && found.is_file() {
        Ok(found)
    } else {
        Err(WireError::new(
            ErrorCode::NotFound,
            format!("\"{program}\" is not on PATH"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scoped(kind: Kind, field: &str, values: &[&str]) -> Capability {
        let mut capability = Capability::new(kind);
        let values = values.iter().map(|v| v.to_string()).collect();
        match field {
            "paths" => capability.paths = values,
            "hosts" => capability.hosts = values,
            _ => capability.programs = values,
        }
        capability
    }

    #[test]
    fn paths_are_checked_after_resolving_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap().join("app");
        let outside = dir.path().canonicalize().unwrap().join("secret");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("key"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, project.join("link")).unwrap();
        let roots = Roots {
            project: Some(project.clone()),
            home: None,
            plugin_data: dir.path().join("data"),
        };
        let granted = [scoped(Kind::FsRead, "paths", &["${project}/src"])];
        let ok = check_path("${project}/src/new.txt", Kind::FsRead, &granted, &roots).unwrap();
        assert_eq!(ok, project.join("src/new.txt"));
        assert!(check_path(
            project.join("src").to_str().unwrap(),
            Kind::FsRead,
            &granted,
            &roots
        )
        .is_ok());
        let wider = [scoped(Kind::FsRead, "paths", &["${project}"])];
        #[cfg(unix)]
        assert_eq!(
            check_path("${project}/link/key", Kind::FsRead, &wider, &roots)
                .unwrap_err()
                .code,
            ErrorCode::CapabilityDenied
        );
        assert_eq!(
            check_path(
                "${project}/src/../../secret/key",
                Kind::FsRead,
                &wider,
                &roots
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidParams
        );
        assert_eq!(
            check_path("${project}/README", Kind::FsWrite, &wider, &roots)
                .unwrap_err()
                .code,
            ErrorCode::CapabilityDenied
        );
        let no_project = Roots {
            project: None,
            ..roots
        };
        assert!(check_path("${project}/src", Kind::FsRead, &granted, &no_project).is_err());
    }

    #[test]
    fn hosts_match_names_wildcards_and_ports() {
        let granted = [scoped(
            Kind::Net,
            "hosts",
            &["api.github.com", "*.example.com", "localhost:8080"],
        )];
        assert!(host_allowed("api.github.com", 443, 443, &granted));
        assert!(host_allowed("API.GitHub.com", 443, 443, &granted));
        assert!(!host_allowed("api.github.com", 8443, 443, &granted));
        assert!(host_allowed("a.example.com", 443, 443, &granted));
        assert!(!host_allowed("example.com", 443, 443, &granted));
        assert!(!host_allowed("evil-example.com", 443, 443, &granted));
        assert!(http_allowed("localhost", 8080, &granted));
        assert!(!http_allowed("localhost", 9090, &granted));
        assert!(!http_allowed("api.github.com", 80, &granted));
    }

    #[test]
    fn only_listed_programs_run() {
        let granted = [scoped(Kind::ProcessRun, "programs", &["git", "/bin/ls"])];
        assert_eq!(
            program("/bin/ls", &granted).unwrap(),
            PathBuf::from("/bin/ls")
        );
        assert_eq!(
            program("rm", &granted).unwrap_err().code,
            ErrorCode::CapabilityDenied
        );
        assert_eq!(
            program("/bin/rm", &granted).unwrap_err().code,
            ErrorCode::CapabilityDenied
        );
    }
}
