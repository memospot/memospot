//! Fake path environment shared by the path-resolution suites.

use super::super::*;
use std::collections::{HashMap, HashSet};
use std::path::Component;

pub(super) struct FakePathEnv {
    home: Option<PathBuf>,
    vars: HashMap<String, String>,
    dirs: HashSet<PathBuf>,
    files: HashMap<PathBuf, String>,
    cwd: Option<PathBuf>,
    platform: Platform,
    drive_relative: HashMap<PathBuf, PathBuf>,
    registry: HashMap<(String, String), String>,
}

impl Default for FakePathEnv {
    fn default() -> Self {
        Self {
            home: None,
            vars: HashMap::new(),
            dirs: HashSet::new(),
            files: HashMap::new(),
            cwd: None,
            platform: SystemPathEnv.platform(),
            drive_relative: HashMap::new(),
            registry: HashMap::new(),
        }
    }
}

impl FakePathEnv {
    pub(super) fn with_home(home: &str) -> Self {
        Self {
            home: Some(PathBuf::from(home)),
            ..Self::default()
        }
    }

    pub(super) fn var(mut self, name: &str, value: &str) -> Self {
        self.vars.insert(name.to_string(), value.to_string());
        self
    }

    pub(super) fn dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.dirs.insert(path.into());
        self
    }

    pub(super) fn file(mut self, path: impl Into<PathBuf>, contents: &str) -> Self {
        self.files.insert(path.into(), contents.to_string());
        self
    }

    pub(super) fn cwd(mut self, path: impl Into<PathBuf>) -> Self {
        self.cwd = Some(path.into());
        self
    }

    pub(super) fn platform(mut self, platform: Platform) -> Self {
        self.platform = platform;
        self
    }

    pub(super) fn drive_relative(
        mut self,
        path: impl Into<PathBuf>,
        resolved: impl Into<PathBuf>,
    ) -> Self {
        self.drive_relative.insert(path.into(), resolved.into());
        self
    }

    pub(super) fn registry(mut self, key: &str, name: &str, value: &str) -> Self {
        self.registry
            .insert((key.to_string(), name.to_string()), value.to_string());
        self
    }
}

impl PathEnv for FakePathEnv {
    fn home(&self) -> Option<PathBuf> {
        self.home.clone()
    }

    fn expand_home(&self, path: &Path) -> Result<PathBuf, HomeExpansionError> {
        let mut components = path.components();
        let mut expanded = PathBuf::new();
        match components.next() {
            Some(Component::Normal(component)) => {
                match component.to_str().and_then(|name| name.strip_prefix('~')) {
                    Some("") => {
                        let home = self.home().ok_or_else(|| {
                            HomeExpansionError::Other(
                                "could not determine the user home directory".to_string(),
                            )
                        })?;
                        expanded.push(home);
                    }
                    Some(user) => {
                        return Err(HomeExpansionError::MissingUser(user.to_string()));
                    }
                    None => expanded.push(component),
                }
            }
            Some(component) => expanded.push(component),
            None => return Ok(expanded),
        }
        for component in components {
            expanded.push(component);
        }
        Ok(expanded)
    }

    fn var(&self, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }

    fn exists(&self, path: &Path) -> bool {
        self.dirs.contains(path) || self.files.contains_key(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.dirs.contains(path)
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        self.files.get(path).cloned()
    }

    fn current_dir(&self) -> Option<PathBuf> {
        self.cwd.clone()
    }

    fn platform(&self) -> Platform {
        self.platform
    }

    fn resolve_drive_relative(&self, path: &Path) -> Option<PathBuf> {
        self.drive_relative.get(path).cloned()
    }

    fn registry_string(&self, key: &str, name: &str) -> Option<String> {
        self.registry
            .get(&(key.to_string(), name.to_string()))
            .cloned()
    }
}

pub(super) fn resolver(env: FakePathEnv) -> PathResolver<FakePathEnv> {
    PathResolver::new(env)
}
