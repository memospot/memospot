use itertools::Itertools;

use std::env::consts::OS;

/// Normalize the suffix of the path, ensuring it ends with a directory separator.
#[inline]
pub fn norm_suffix(path: &str) -> String {
    let p = path.to_string();
    if p.contains('/') && !p.ends_with('/') {
        return p + "/";
    }
    if p.contains('\\') && !p.ends_with('\\') {
        return p + "\\";
    }
    p
}

/// Convert all backslashes to slashes.
///
/// Also replaces duplicated slashes with a single slash.
#[inline]
pub fn to_slash(path: &str) -> String {
    path.replace('\\', "/").replace("//", "/")
}

/// Build a list of known paths to check for absolute resource paths, from
/// caller-supplied prefixes plus legacy constants.
///
/// The caller supplies the resolved data directories, suffix-normalized:
/// migrations must not re-derive them, because a second resolver with
/// divergent semantics previously omitted the real data directory on
/// XDG-based systems. Legacy constants cover absolute paths written by
/// historical install layouts.
pub fn build_path_list(injected: &[String]) -> Vec<String> {
    let mut paths: Vec<String> = injected.to_vec();

    // Legacy constants: absolute paths written by historical install layouts.
    paths.push("/var/opt/memos/".to_string());
    if let Ok(bin) = std::env::current_exe()
        && let Some(cwd) = bin.parent()
    {
        paths.push(norm_suffix(cwd.to_string_lossy().as_ref()));
    }
    if OS == "windows"
        && let Ok(program_data) = std::env::var("PROGRAMDATA")
    {
        paths.push(format!("{program_data}\\memos\\"));
    }
    paths.into_iter().unique().collect()
}

/// Strip known path prefixes from an absolute resource path, then normalize
/// separators and any leading slash. Shared by the resource-path migrations.
pub fn strip_known_prefix(path: &str, paths: &[String]) -> String {
    let mut new_path = path.to_string();
    for p in paths {
        new_path = new_path.trim_start_matches(p).to_string();
    }
    to_slash(&new_path).trim_start_matches('/').to_string()
}

#[cfg(test)]
mod tests;
