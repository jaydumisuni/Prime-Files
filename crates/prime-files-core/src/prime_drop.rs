//! Session-local Prime Drop selection and popup lifecycle.
//! Transport receipts are separate; this does not simulate device discovery or transfers.
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    Seconds30,
    #[default]
    Minutes10,
    Always,
}
impl Visibility {
    pub fn millis(self) -> Option<u64> {
        match self { Self::Seconds30 => Some(30_000), Self::Minutes10 => Some(600_000), Self::Always => None }
    }
    pub fn label(self) -> &'static str {
        match self { Self::Seconds30 => "30 seconds", Self::Minutes10 => "10 minutes", Self::Always => "Always" }
    }
}
pub const POPUP_IDLE_MS: u64 = 90_000;

#[derive(Debug, Default)]
pub struct DropState {
    visible: bool,
    enabled: bool,
    duration: Visibility,
    last_activity: u64,
    expires_at: Option<u64>,
    paths: Vec<PathBuf>,
}
impl DropState {
    pub fn visible(&self) -> bool { self.visible }
    pub fn enabled(&self) -> bool { self.enabled }
    pub fn duration(&self) -> Visibility { self.duration }
    pub fn paths(&self) -> &[PathBuf] { &self.paths }
    pub fn show(&mut self, now: u64) { self.visible = true; self.touch(now); }
    pub fn hide(&mut self) { self.visible = false; }
    pub fn touch(&mut self, now: u64) { self.last_activity = now; }
    pub fn set_enabled(&mut self, enabled: bool, now: u64) {
        self.enabled = enabled;
        self.expires_at = if enabled { self.duration.millis().map(|ms| now.saturating_add(ms)) } else { None };
        self.touch(now);
    }
    pub fn set_duration(&mut self, duration: Visibility, now: u64) {
        self.duration = duration;
        self.set_enabled(self.enabled, now);
    }
    pub fn add_paths(&mut self, paths: impl IntoIterator<Item=PathBuf>, now: u64) {
        for path in paths {
            if !self.paths.contains(&path) { self.paths.push(path); }
        }
        self.touch(now);
    }
    pub fn remove(&mut self, index: usize, now: u64) {
        if index < self.paths.len() { self.paths.remove(index); }
        self.touch(now);
    }
    pub fn tick(&mut self, now: u64, engaged: bool) {
        if self.expires_at.is_some_and(|end| now >= end) { self.enabled = false; self.expires_at = None; }
        if engaged { self.touch(now); }
        if self.visible && now.saturating_sub(self.last_activity) >= POPUP_IDLE_MS { self.hide(); }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    #[test]
    fn queue_survives_hide_and_reopen_and_removal_is_selection_only() {
        let mut state = DropState::default();
        state.show(0);
        state.add_paths([PathBuf::from("/tmp/a"),PathBuf::from("/tmp/b"),PathBuf::from("/tmp/a")],1);
        assert_eq!(state.paths().len(),2);
        state.hide();
        state.show(100);
        assert_eq!(state.paths().len(),2);
        state.remove(0,101);
        assert_eq!(state.paths(), &[PathBuf::from("/tmp/b")]);
    }
    #[test]
    fn idle_hide_is_independent_of_visibility_and_active_drag() {
        let mut state = DropState::default();
        state.show(0);
        state.set_enabled(true,0);
        state.set_duration(Visibility::Always,0);
        state.tick(100_000,true);
        assert!(state.visible());
        state.tick(190_001,false);
        assert!(!state.visible());
        assert!(state.enabled());
    }
    #[test]
    fn duration_expiry_does_not_clear_selection_or_close_panel() {
        let mut state = DropState::default();
        state.show(0);
        state.set_enabled(true,0);
        state.set_duration(Visibility::Seconds30,0);
        state.add_paths([PathBuf::from("/tmp/a")],1);
        state.tick(30_001,false);
        assert!(!state.enabled());
        assert!(state.visible());
        assert_eq!(state.paths().len(),1);
    }
}

