//! The settings of this computer, in `settings.json`. Keys as in the Mac's `OlazPrefs` ("olaz.sendTyping").
//! What belongs to an account is in the store or on the server, not here.

use std::cell::RefCell;
use std::path::PathBuf;

use serde_json::{Map, Value};

pub struct Prefs {
    /// `None` keeps nothing (the demo).
    file: Option<PathBuf>,
    values: RefCell<Map<String, Value>>,
}

impl Prefs {
    pub fn open(file: Option<PathBuf>) -> Self {
        let values = file.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok());
        Self { file, values: RefCell::new(values.unwrap_or_default()) }
    }

    pub fn bool(&self, key: &str, default: bool) -> bool {
        self.values.borrow().get(key).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn int(&self, key: &str, default: i64) -> i64 {
        self.values.borrow().get(key).and_then(Value::as_i64).unwrap_or(default)
    }

    pub fn text(&self, key: &str) -> Option<String> {
        self.values.borrow().get(key).and_then(Value::as_str).map(str::to_owned)
    }

    /// `Null` forgets the key. Says whether it was kept.
    pub fn set(&self, key: &str, value: impl Into<Value>) -> bool {
        let value = value.into();
        let mut values = self.values.borrow_mut();
        if value.is_null() {
            values.remove(key);
        } else {
            values.insert(key.to_owned(), value);
        }
        let Some(file) = &self.file else { return true };
        // Written beside it and renamed: a crash never leaves half a file.
        let new = file.with_extension("json.new");
        let text = Value::Object(values.clone()).to_string();
        std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, file)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::Prefs;

    #[test]
    fn settings_survive_a_restart() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("settings.json");
        let prefs = Prefs::open(Some(file.clone()));
        assert!(prefs.bool("olaz.sendTyping", true));
        assert!(prefs.set("olaz.sendTyping", false) && prefs.set("olaz.textSize", 3) && prefs.set("name", "ô"));
        let prefs = Prefs::open(Some(file.clone()));
        assert!(!prefs.bool("olaz.sendTyping", true));
        assert_eq!((prefs.int("olaz.textSize", 0), prefs.text("name").as_deref()), (3, Some("ô")));
        prefs.set("name", serde_json::Value::Null);
        assert_eq!(Prefs::open(Some(file.clone())).text("name"), None);
        // A damaged file means the defaults, not a crash.
        std::fs::write(&file, "{").expect("written");
        assert!(Prefs::open(Some(file)).bool("olaz.sendTyping", true));
    }
}
