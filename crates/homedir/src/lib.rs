//! Enable expansion of tildes in paths
//!
//! Patched to work on Windows. Lacks resolving of `~user` on Windows.
//!
//! - ~ expands using the HOME environmental variable.
//! - if HOME does not exist, lookup current user in the user database
//!
//! - ~`user` will expand to the user's home directory from the user database
//!
//! Example:
//!
//! ```no_run
//! use homedir::HomeDirExt;
//!
//! let public_html = "~/public_html".expand_home().unwrap();
//! ```

use home::home_dir;
use std::path::{Component, Path, PathBuf};

#[cfg(not(target_os = "windows"))]
use nix::unistd::{Uid, User};

#[cfg(test)]
mod tests;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
/// Error while expanding path
pub enum Error {
    /// The user being looked up is not in the user database
    #[error("the user {0} does not exist in the user database")]
    MissingEntry(String),

    /// Can't find name for current user.
    #[error("the current user (numeric id {0}) does not exist in the user database")]
    CurrentUserDoesNotExist(u32),
}

/// The expansion trait extension
pub trait HomeDirExt {
    /// Expands a users home directory signified by a tilde.
    ///
    /// Note: This function currently does not resolve `~user` on Windows.
    ///
    /// Examples:
    /// ```
    /// # use homedir::{Error, HomeDirExt};
    /// # use std::path::PathBuf;
    ///
    /// // A path without a leading tilde is returned unchanged.
    /// assert_eq!(
    ///     "foo/bar".expand_home().unwrap(),
    ///     PathBuf::from("foo/bar")
    /// );
    ///
    /// // A `~user` prefix whose user is not in the user database is an error.
    /// assert!(matches!(
    ///     "~_foobar_/public_html".expand_home(),
    ///     Err(Error::MissingEntry(_))
    /// ));
    /// ```
    ///
    /// The `~` and `~user` forms depend on the `HOME` environment variable
    /// and the user database, so they are only compiled, not run, here:
    ///
    /// ```no_run
    /// # use homedir::HomeDirExt;
    ///
    /// let public_html = "~/public_html".expand_home().unwrap();
    ///
    /// // Resolves to `/home/john_doe/public_html` on a system where a
    /// // `john_doe` user exists.
    /// let john_doe_html = "~john_doe/public_html".expand_home().unwrap();
    ///
    /// // Resolves to `/root` on Linux (non-Windows only).
    /// let root_home = "~root".expand_home().unwrap();
    /// ```
    fn expand_home(&self) -> Result<PathBuf, Error>;
}

impl HomeDirExt for Path {
    fn expand_home(&self) -> Result<PathBuf, Error> {
        expand_tilde(self, getenv())
    }
}

/// Expand `~` using the supplied home directory, falling back to
/// the current user-database entry when none is supplied. `~user`
/// always resolves through the user database.
pub(crate) fn expand_tilde(path: &Path, home: Option<PathBuf>) -> Result<PathBuf, Error> {
    let mut expanded = PathBuf::new();
    let mut comps = path.components();

    match comps.next() {
        Some(Component::Normal(os)) => {
            if let Some(s) = os.to_str() {
                match s {
                    "~" => {
                        let p = home
                            .ok_or(Error::MissingEntry)
                            .or_else(|_| getent_current())?;
                        expanded.push(p);
                    }
                    s if s.starts_with('~') => {
                        expanded.push(getent(&s[1..])?);
                    }
                    s => expanded.push(s),
                }
            } else {
                expanded.push(os)
            }
        }
        Some(comp) => expanded.push(comp),
        None => return Ok(expanded),
    };

    for comp in comps {
        expanded.push(comp);
    }

    Ok(expanded)
}

impl<T> HomeDirExt for T
where
    T: AsRef<Path>,
{
    fn expand_home(&self) -> Result<PathBuf, Error> {
        self.as_ref().expand_home()
    }
}

pub(crate) fn getenv() -> Option<PathBuf> {
    home_dir()
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn getent(name: &str) -> Result<PathBuf, Error> {
    let usr = User::from_name(name).map_err(|_| Error::MissingEntry(name.to_string()))?;
    let usr = usr.ok_or_else(|| Error::MissingEntry(name.to_string()))?;

    Ok(usr.dir)
}
#[cfg(target_os = "windows")]
pub(crate) fn getent(name: &str) -> Result<PathBuf, Error> {
    // Not implemented. Always return error on Windows.
    Err(Error::MissingEntry(name.to_string()))
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn getent_current() -> Result<PathBuf, Error> {
    let uid = Uid::current();
    let usr = User::from_uid(uid).map_err(|_| Error::CurrentUserDoesNotExist(uid.as_raw()))?;
    let usr = usr.ok_or_else(|| Error::CurrentUserDoesNotExist(uid.as_raw()))?;

    Ok(usr.dir)
}
#[cfg(target_os = "windows")]
pub(crate) fn getent_current() -> Result<PathBuf, Error> {
    // Not implemented. Always return error on Windows.
    Err(Error::CurrentUserDoesNotExist(0))
}
