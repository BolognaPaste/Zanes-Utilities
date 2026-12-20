//! Everything the optimizer reads or changes on the PC goes through [`System`]. The real PC is `this_pc::ThisPc`; tests
//! and `--opt-specs` use `fake::FakeSystem`; [`ReadOnly`] wraps either one so nothing can change.

use std::path::PathBuf;
use std::sync::Arc;

use super::Specs;

/// A power plan. `guid` is lower case, or empty when unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scheme {
    /// The plan's GUID.
    pub guid: String,
    /// The plan's name.
    pub name: String,
}

/// The PC's hardware, registry and power plans. Registry keys are under HKEY_CURRENT_USER, written without "HKCU\".
pub trait System: Send + Sync {
    /// The hardware details.
    fn specs(&self) -> Result<Specs, String>;
    /// A REG_DWORD value; None when it is missing or not a DWORD.
    fn dword(&self, key: &str, name: &str) -> Option<u32>;
    /// Never treat an unreadable value as absent when creating an undo record.
    fn original(&self, key: &str, name: &str) -> Result<Option<u32>, String> {
        Ok(self.dword(key, name))
    }
    /// Writes a REG_DWORD value, creating the key. True on success.
    fn set_dword(&self, key: &str, name: &str, value: u32) -> bool;
    /// Deletes a value. False when it could not be deleted (or was not there).
    fn delete_value(&self, key: &str, name: &str) -> bool;
    /// The REG_SZ values of a key as (name, data), in registry order. Empty when the key is missing.
    fn strings(&self, key: &str) -> Vec<(String, String)>;
    /// Writes a REG_SZ value, creating the key. True on success.
    fn set_string(&self, key: &str, name: &str, data: &str) -> bool;
    /// The active power plan.
    fn active_scheme(&self) -> Scheme;
    /// Makes a power plan active. True on success.
    fn set_active_scheme(&self, guid: &str) -> bool;
    /// Copies a power plan; returns the new plan's GUID as printed.
    fn duplicate_scheme(&self, guid: &str) -> Option<String>;
    /// The LOCALAPPDATA folder, where Unreal games keep their settings.
    fn local_app_data(&self) -> Option<PathBuf>;
    /// False when nothing may be changed (see [`ReadOnly`]).
    fn can_change(&self) -> bool {
        true
    }
}

/// Wraps a system so it can only be read: every change fails. Used for `--screenshot` runs, so they can never change
/// anything on the PC.
#[derive(Clone)]
pub struct ReadOnly(pub Arc<dyn System>);

impl System for ReadOnly {
    fn specs(&self) -> Result<Specs, String> {
        self.0.specs()
    }

    fn dword(&self, key: &str, name: &str) -> Option<u32> {
        self.0.dword(key, name)
    }

    fn set_dword(&self, _key: &str, _name: &str, _value: u32) -> bool {
        false
    }

    fn delete_value(&self, _key: &str, _name: &str) -> bool {
        false
    }

    fn strings(&self, key: &str) -> Vec<(String, String)> {
        self.0.strings(key)
    }

    fn set_string(&self, _key: &str, _name: &str, _data: &str) -> bool {
        false
    }

    fn active_scheme(&self) -> Scheme {
        self.0.active_scheme()
    }

    fn set_active_scheme(&self, _guid: &str) -> bool {
        false
    }

    fn duplicate_scheme(&self, _guid: &str) -> Option<String> {
        None
    }

    fn local_app_data(&self) -> Option<PathBuf> {
        self.0.local_app_data()
    }

    fn can_change(&self) -> bool {
        false
    }
}

/// A tiny system for unit tests: fixed answers, and every change is written to `log`.
#[cfg(test)]
pub(crate) mod probe {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::{Scheme, Specs, System};

    #[derive(Default)]
    pub(crate) struct Probe {
        pub(crate) log: Mutex<Vec<String>>,
    }

    impl Probe {
        pub(crate) fn changes(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }

        fn note(&self, line: String) {
            self.log.lock().unwrap().push(line);
        }
    }

    impl System for Probe {
        fn specs(&self) -> Result<Specs, String> {
            Ok(Specs { os: "Probe".into(), ..Default::default() })
        }

        fn dword(&self, _key: &str, _name: &str) -> Option<u32> {
            Some(7)
        }

        fn set_dword(&self, key: &str, name: &str, value: u32) -> bool {
            self.note(format!("set {key}|{name}={value}"));
            true
        }

        fn delete_value(&self, key: &str, name: &str) -> bool {
            self.note(format!("delete {key}|{name}"));
            true
        }

        fn strings(&self, _key: &str) -> Vec<(String, String)> {
            vec![("a".into(), "b".into())]
        }

        fn set_string(&self, key: &str, name: &str, data: &str) -> bool {
            self.note(format!("text {key}|{name}={data}"));
            true
        }

        fn active_scheme(&self) -> Scheme {
            Scheme { guid: "g".into(), name: "n".into() }
        }

        fn set_active_scheme(&self, guid: &str) -> bool {
            self.note(format!("power {guid}"));
            true
        }

        fn duplicate_scheme(&self, guid: &str) -> Option<String> {
            self.note(format!("duplicate {guid}"));
            Some("new".into())
        }

        fn local_app_data(&self) -> Option<PathBuf> {
            Some(PathBuf::from(r"C:\Local"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::probe::Probe;
    use super::*;

    #[test]
    fn the_default_allows_changes() {
        let probe = Probe::default();
        assert!(probe.can_change());
        assert!(probe.set_dword("K", "N", 1));
        assert_eq!(probe.changes(), ["set K|N=1"]);
    }

    #[test]
    fn read_only_refuses_every_change() {
        let probe = Arc::new(Probe::default());
        let ro = ReadOnly(probe.clone());
        assert!(!ro.set_dword("K", "N", 1));
        assert!(!ro.delete_value("K", "N"));
        assert!(!ro.set_string("K", "N", "d"));
        assert!(!ro.set_active_scheme("g"));
        assert_eq!(ro.duplicate_scheme("g"), None);
        assert!(!ro.can_change());
        assert_eq!(ro.specs().unwrap().os, "Probe");
        assert_eq!(ro.dword("K", "N"), Some(7));
        assert_eq!(ro.strings("K"), [("a".to_owned(), "b".to_owned())]);
        assert_eq!(ro.active_scheme().guid, "g");
        assert_eq!(ro.local_app_data(), Some(PathBuf::from(r"C:\Local")));
        assert!(probe.changes().is_empty());
    }

    #[test]
    fn read_only_can_wrap_read_only() {
        let probe = Arc::new(Probe::default());
        let ro = ReadOnly(probe.clone());
        let outer = ReadOnly(Arc::new(ro.clone()));
        assert_eq!(outer.dword("K", "N"), Some(7));
        assert_eq!(outer.active_scheme().name, "n");
        assert!(!outer.can_change());
        assert!(!outer.set_dword("K", "N", 2));
        assert!(!outer.set_active_scheme("g"));
        assert!(probe.changes().is_empty());
    }
}
