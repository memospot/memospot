use crate::paths::{HomeExpansionError, PathEnv, PathResolver, Platform};
use std::path::{Component, Path, PathBuf};

pub(super) struct FakeEnv {
    home: Option<PathBuf>,
    cwd: Option<PathBuf>,
}

impl FakeEnv {
    pub(super) fn with_home(home: impl Into<PathBuf>) -> Self {
        Self {
            home: Some(home.into()),
            cwd: None,
        }
    }

    pub(super) fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }
}

impl PathEnv for FakeEnv {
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

    fn var(&self, _name: &str) -> Option<String> {
        None
    }

    fn exists(&self, _path: &Path) -> bool {
        false
    }

    fn is_dir(&self, _path: &Path) -> bool {
        false
    }

    fn read_to_string(&self, _path: &Path) -> Option<String> {
        None
    }

    fn current_dir(&self) -> Option<PathBuf> {
        self.cwd.clone()
    }

    fn platform(&self) -> Platform {
        Platform::Linux
    }

    fn resolve_drive_relative(&self, _path: &Path) -> Option<PathBuf> {
        None
    }

    fn registry_string(&self, _key: &str, _name: &str) -> Option<String> {
        None
    }
}

pub(super) fn resolver(env: FakeEnv) -> PathResolver<FakeEnv> {
    PathResolver::new(env)
}
