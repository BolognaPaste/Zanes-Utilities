//! In-memory registry and power plans. No calls to Windows, even on a failed change.
use super::{Scheme, Specs, System};
use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

#[derive(Default)]
pub struct FakeSystem {
    pub specs: Specs,
    pub local: Option<PathBuf>,
    pub registry: Mutex<BTreeMap<(String, String), u32>>,
    pub gpu: Mutex<BTreeMap<String, String>>,
    pub power: Mutex<Scheme>,
    pub fail: Mutex<Option<String>>,
}
impl FakeSystem {
    fn allows(&self, name: &str) -> bool {
        self.fail.lock().unwrap().as_deref() != Some(name)
    }
}
impl System for FakeSystem {
    fn specs(&self) -> Result<Specs, String> {
        Ok(self.specs.clone())
    }
    fn dword(&self, k: &str, n: &str) -> Option<u32> {
        self.registry.lock().unwrap().get(&(k.into(), n.into())).copied()
    }
    fn set_dword(&self, k: &str, n: &str, v: u32) -> bool {
        if !self.allows(n) {
            return false;
        }
        self.registry.lock().unwrap().insert((k.into(), n.into()), v);
        true
    }
    fn delete_value(&self, k: &str, n: &str) -> bool {
        if !self.allows(n) {
            return false;
        }
        if k == super::GPU_KEY {
            return self.gpu.lock().unwrap().remove(n).is_some();
        }
        self.registry.lock().unwrap().remove(&(k.into(), n.into())).is_some()
    }
    fn strings(&self, _: &str) -> Vec<(String, String)> {
        self.gpu.lock().unwrap().clone().into_iter().collect()
    }
    fn set_string(&self, _: &str, n: &str, d: &str) -> bool {
        if !self.allows(n) {
            return false;
        }
        self.gpu.lock().unwrap().insert(n.into(), d.into());
        true
    }
    fn active_scheme(&self) -> Scheme {
        self.power.lock().unwrap().clone()
    }
    fn set_active_scheme(&self, g: &str) -> bool {
        if !self.allows(g) {
            return false;
        }
        *self.power.lock().unwrap() =
            Scheme { guid: g.into(), name: if g == super::HIGH || g == COPY { "High performance" } else { "Balanced" }.into() };
        true
    }
    fn duplicate_scheme(&self, _: &str) -> Option<String> {
        Some(COPY.into())
    }
    fn local_app_data(&self) -> Option<PathBuf> {
        self.local.clone()
    }
}
const COPY: &str = "11111111-2222-3333-4444-555555555555";
