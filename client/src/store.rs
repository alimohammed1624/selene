//! What the client remembers for each VM: pinned and recent programs, and games
//! that the user opens without preparing them.

use std::{cell::RefCell, collections::BTreeMap, fs, path::PathBuf};

use gtk::glib;
use serde::{Deserialize, Serialize};

const RECENT: usize = 12;

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Debug)]
#[serde(default)]
pub struct Memory {
    pub pinned: Vec<String>,
    pub recent: Vec<String>,
    pub as_is: Vec<String>,
    /// The user has read what "Use Your GPU" does.
    pub gpu_explained: bool,
    /// Whether the desktop and games open on the whole screen.
    pub full_screen: bool,
}

impl Memory {
    pub fn opened(&mut self, id: &str) {
        self.recent.retain(|old| old != id);
        self.recent.insert(0, id.to_owned());
        self.recent.truncate(RECENT);
    }

    pub fn toggle_pin(&mut self, id: &str) {
        let count = self.pinned.len();
        self.pinned.retain(|old| old != id);
        if self.pinned.len() == count {
            self.pinned.push(id.to_owned());
        }
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.pinned.iter().any(|old| old == id)
    }
}

pub struct Store {
    path: PathBuf,
    all: RefCell<BTreeMap<String, Memory>>,
}

impl Store {
    pub fn load() -> Self {
        let path = glib::user_config_dir().join("selene/client.json");
        // A damaged file costs only the pins, so start again without them.
        let all = fs::read(&path).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        Self { path, all: RefCell::new(all) }
    }

    pub fn get(&self, vm: &str) -> Memory {
        self.all.borrow().get(vm).cloned().unwrap_or_default()
    }

    pub fn change(&self, vm: &str, change: impl FnOnce(&mut Memory)) {
        change(self.all.borrow_mut().entry(vm.to_owned()).or_default());
        if let Err(error) = self.save() {
            glib::g_warning!("selene", "{} could not be saved: {error}", self.path.display());
        }
    }

    /// Forgets a VM that is gone.
    pub fn forget(&self, vm: &str) {
        self.change(vm, |memory| *memory = Memory::default());
    }

    fn save(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let new = self.path.with_extension("new");
        fs::write(&new, serde_json::to_vec_pretty(&*self.all.borrow())?)?;
        fs::rename(new, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_recent_programs_once_and_newest_first() {
        let mut memory = Memory::default();
        for id in ["a", "b", "a"] {
            memory.opened(id);
        }
        assert_eq!(memory.recent, ["a", "b"]);
        (0..50).for_each(|id| memory.opened(&id.to_string()));
        assert_eq!((memory.recent.len(), memory.recent[0].as_str()), (RECENT, "49"));
    }

    #[test]
    fn pins_and_unpins() {
        let mut memory = Memory::default();
        memory.toggle_pin("a");
        assert!(memory.is_pinned("a"));
        memory.toggle_pin("a");
        assert!(!memory.is_pinned("a"));
    }
}
