use crate::Config;

/// Restart impact of configuration edits.
///
/// Only theme, animation, and locale changes apply live. Every other
/// difference requires restarting Memospot, so unknown future fields
/// fail closed toward restart: blank them above only if they genuinely
/// take effect without one.
impl Config {
    pub fn restart_required(&self, other: &Self) -> bool {
        let mut before = self.clone();
        let mut after = other.clone();
        for config in [&mut before, &mut after] {
            config.memospot.window.theme = None;
            config.memospot.window.reduce_animation = None;
            config.memospot.window.locale = None;
        }
        before != after
    }
}

#[cfg(test)]
mod tests;
