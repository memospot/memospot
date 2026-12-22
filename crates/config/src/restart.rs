use crate::memospot::ServerUpdater;
use crate::{Config, Memos};

/// Restart impact of configuration edits.
///
/// Only theme, animation, locale, and server-updater preference
/// changes apply live. Every other difference requires restarting
/// Memospot, so unknown future fields fail closed toward restart:
/// blank them above only if they genuinely take effect without one.
impl Config {
    /// Whether a save must hot-restart the managed Memos server.
    ///
    /// Three-tier classification: live fields (theme, reduce
    /// animation, locale) apply without any restart; the `memos.*`
    /// server-start fields hot-restart in place when both the
    /// previous and candidate configurations intend a local managed
    /// server and the remote URL is untouched by this save;
    /// everything else — including any remote-target switch in
    /// either direction — stays full-restart-required. The
    /// local-intended booleans come from the caller's remote
    /// resolution (managed or invalid-binary targets); the
    /// comparison is against the previous current configuration,
    /// not the startup baseline, so reverting a hot field hot-
    /// restarts just like changing it did. The hot-field test
    /// enumerates the server-start fields explicitly: a future
    /// `Memos` field that is not a server-start field must not
    /// classify hot by default, so unknown fields stay
    /// full-restart-required (fail-closed) until classified here.
    pub fn server_hot_restart_needed(
        previous: &Self,
        candidate: &Self,
        previous_is_local_intended: bool,
        candidate_is_local_intended: bool,
    ) -> bool {
        previous_is_local_intended
            && candidate_is_local_intended
            && previous.memospot.remote.url == candidate.memospot.remote.url
            && hot_fields_differ(&previous.memos, &candidate.memos)
    }

    /// Absorb the hot-tier fields of a successfully hot-applied
    /// snapshot into this restart baseline.
    ///
    /// Only the enumerated server-start fields move (see
    /// `server_hot_restart_needed`); full-restart divergence
    /// elsewhere in the baseline is preserved, and a future field
    /// is not absorbed until it is classified hot.
    pub fn absorb_hot_restart_fields(&mut self, snapshot: &Self) {
        copy_hot_fields(&mut self.memos, &snapshot.memos);
    }

    pub fn restart_required(&self, other: &Self) -> bool {
        let mut before = self.clone();
        let mut after = other.clone();
        for config in [&mut before, &mut after] {
            config.memospot.window.theme = None;
            config.memospot.window.reduce_animation = None;
            config.memospot.window.locale = None;
            // Server-updater preferences apply live on the updater
            // screen and never restart Memospot or the server.
            config.memospot.server_updater = ServerUpdater::default();
        }
        before != after
    }
}

/// Whether any enumerated server-start field differs.
///
/// The enumeration is the classification: fields added to `Memos`
/// later are not hot (and never absorbed) until listed here.
fn hot_fields_differ(left: &Memos, right: &Memos) -> bool {
    left.binary_path != right.binary_path
        || left.working_dir != right.working_dir
        || left.data != right.data
        || left.demo != right.demo
        || left.mode != right.mode
        || left.addr != right.addr
        || left.port != right.port
        || left.env != right.env
}

/// Copy only the enumerated server-start fields.
fn copy_hot_fields(target: &mut Memos, snapshot: &Memos) {
    target.binary_path.clone_from(&snapshot.binary_path);
    target.working_dir.clone_from(&snapshot.working_dir);
    target.data.clone_from(&snapshot.data);
    target.demo = snapshot.demo;
    target.mode.clone_from(&snapshot.mode);
    target.addr.clone_from(&snapshot.addr);
    target.port = snapshot.port;
    target.env.clone_from(&snapshot.env);
}

#[cfg(test)]
mod tests;
