//! Typed services keyed by `TypeId` and name.
//!
//! A service is usually a trait object: implement [`Service`] for `dyn MyTrait` and provide an `Arc<dyn MyTrait>`.
//! `Service::NAME` is the service kind that manifests name in `[inject]` and `[provides]`.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::{KernelError, Result};

/// Marker for service types. Implement it for the trait object type:
///
/// ```ignore
/// pub trait Clock: Send + Sync { fn now(&self) -> i64; }
/// impl Service for dyn Clock { const NAME: &'static str = "clock"; }
/// ```
pub trait Service: Send + Sync + 'static {
    /// The service kind, as named in `[inject]` and `[provides]`.
    const NAME: &'static str;
}

/// The name a provider registers under when it means to be the default.
pub const DEFAULT_NAME: &str = "default";

struct Entry {
    kind: &'static str,
    provider: Option<Arc<str>>,
    seq: u64,
    value: Box<dyn Any + Send + Sync>,
}

/// Who provides what, for status pages and tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceInfo {
    pub kind: String,
    pub name: String,
    /// The providing plugin; `None` for services the app provides on the kernel.
    pub provider: Option<String>,
}

#[derive(Default)]
pub(crate) struct Services {
    map: RwLock<HashMap<TypeId, BTreeMap<String, Entry>>>,
    seq: AtomicU64,
    defaults: RwLock<HashMap<String, String>>,
}

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|p| p.into_inner())
}
fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|p| p.into_inner())
}

impl Services {
    pub(crate) fn set_defaults(&self, d: HashMap<String, String>) {
        *write(&self.defaults) = d;
    }

    /// Adds a provider. Returns its sequence number, needed to remove exactly this registration.
    pub(crate) fn insert<S: ?Sized + Service>(
        &self,
        provider: Option<Arc<str>>,
        name: &str,
        svc: Arc<S>,
    ) -> Result<u64, KernelError> {
        if name.is_empty() || name.len() > 64 {
            return Err(KernelError::Conflict(format!("bad service name `{name}`")));
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut map = write(&self.map);
        let slot = map.entry(TypeId::of::<S>()).or_default();
        if let Some(e) = slot.get(name) {
            return Err(KernelError::Conflict(format!(
                "service {}:{name} is already provided by {}",
                S::NAME,
                e.provider.as_deref().unwrap_or("the app")
            )));
        }
        slot.insert(
            name.to_string(),
            Entry {
                kind: S::NAME,
                provider,
                seq,
                value: Box::new(svc),
            },
        );
        Ok(seq)
    }

    /// Removes the registration `seq` of `name`, if it is still there.
    pub(crate) fn remove(&self, type_id: TypeId, name: &str, seq: u64) -> bool {
        let mut map = write(&self.map);
        let Some(slot) = map.get_mut(&type_id) else {
            return false;
        };
        if slot.get(name).is_some_and(|e| e.seq == seq) {
            slot.remove(name);
            return true;
        }
        false
    }

    pub(crate) fn remove_named<S: ?Sized + Service>(&self, name: &str) -> bool {
        let mut map = write(&self.map);
        map.get_mut(&TypeId::of::<S>())
            .and_then(|s| s.remove(name))
            .is_some()
    }

    pub(crate) fn get_named<S: ?Sized + Service>(&self, name: &str) -> Option<Arc<S>> {
        let map = read(&self.map);
        map.get(&TypeId::of::<S>())?
            .get(name)?
            .value
            .downcast_ref::<Arc<S>>()
            .cloned()
    }

    /// The default provider: the configured default name for the kind, then `default`, then the oldest.
    /// The plugin that provides `S` under `name` (`None` when the app does, or nobody).
    pub(crate) fn provider_of<S: ?Sized + Service>(&self, name: &str) -> Option<String> {
        let map = read(&self.map);
        map.get(&TypeId::of::<S>())?
            .get(name)?
            .provider
            .as_deref()
            .map(str::to_string)
    }

    pub(crate) fn get<S: ?Sized + Service>(&self) -> Option<Arc<S>> {
        let map = read(&self.map);
        let slot = map.get(&TypeId::of::<S>())?;
        let preferred = read(&self.defaults).get(S::NAME).cloned();
        let entry = preferred
            .and_then(|n| slot.get(&n))
            .or_else(|| slot.get(DEFAULT_NAME))
            .or_else(|| slot.values().min_by_key(|e| e.seq))?;
        entry.value.downcast_ref::<Arc<S>>().cloned()
    }

    pub(crate) fn all<S: ?Sized + Service>(&self) -> Vec<(String, Arc<S>)> {
        let map = read(&self.map);
        let Some(slot) = map.get(&TypeId::of::<S>()) else {
            return Vec::new();
        };
        let mut v: Vec<(u64, String, Arc<S>)> = slot
            .iter()
            .filter_map(|(n, e)| {
                e.value
                    .downcast_ref::<Arc<S>>()
                    .map(|s| (e.seq, n.clone(), s.clone()))
            })
            .collect();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|(_, n, s)| (n, s)).collect()
    }

    /// Is there at least one provider of this kind?
    pub(crate) fn has_kind(&self, kind: &str) -> bool {
        read(&self.map)
            .values()
            .any(|slot| slot.values().any(|e| e.kind == kind))
    }

    pub(crate) fn list(&self) -> Vec<ServiceInfo> {
        let map = read(&self.map);
        let mut out: Vec<ServiceInfo> = map
            .values()
            .flat_map(|slot| {
                slot.iter().map(|(n, e)| ServiceInfo {
                    kind: e.kind.to_string(),
                    name: n.clone(),
                    provider: e.provider.as_deref().map(str::to_string),
                })
            })
            .collect();
        out.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
        out
    }
}

/// A message for the owner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub level: NotifyLevel,
    /// An in-app link, such as `/live`.
    #[serde(default)]
    pub url: Option<String>,
    /// Filled in by the kernel: the plugin that sent it.
    #[serde(default)]
    pub plugin: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyLevel {
    #[default]
    Info,
    Warn,
    Alert,
}

/// A notification channel (`notify.*` plugins provide it). [`crate::Notifier`] fans out to every provider.
#[async_trait]
pub trait NotifyChannel: Send + Sync {
    async fn send(&self, n: &Notification) -> Result<()>;
}

impl Service for dyn NotifyChannel {
    const NAME: &'static str = "notify";
}

#[cfg(test)]
mod tests {
    use super::*;

    trait Greeter: Send + Sync {
        fn hi(&self) -> String;
    }
    impl Service for dyn Greeter {
        const NAME: &'static str = "greeter";
    }
    struct G(&'static str);
    impl Greeter for G {
        fn hi(&self) -> String {
            self.0.to_string()
        }
    }

    #[test]
    fn default_provider_rules() {
        let s = Services::default();
        assert!(s.get::<dyn Greeter>().is_none());
        let a = s
            .insert::<dyn Greeter>(None, "a", Arc::new(G("a")))
            .unwrap();
        s.insert::<dyn Greeter>(None, "b", Arc::new(G("b")))
            .unwrap();
        assert_eq!(s.get::<dyn Greeter>().unwrap().hi(), "a", "oldest wins");
        s.insert::<dyn Greeter>(None, DEFAULT_NAME, Arc::new(G("d")))
            .unwrap();
        assert_eq!(s.get::<dyn Greeter>().unwrap().hi(), "d", "`default` wins");
        s.set_defaults(HashMap::from([("greeter".into(), "b".into())]));
        assert_eq!(
            s.get::<dyn Greeter>().unwrap().hi(),
            "b",
            "configured default wins"
        );
        assert!(s
            .insert::<dyn Greeter>(None, "a", Arc::new(G("x")))
            .is_err());
        assert_eq!(s.all::<dyn Greeter>().len(), 3);
        assert!(s.has_kind("greeter"));
        assert!(!s.remove(TypeId::of::<dyn Greeter>(), "a", a + 100));
        assert!(s.remove(TypeId::of::<dyn Greeter>(), "a", a));
        assert_eq!(s.get_named::<dyn Greeter>("b").unwrap().hi(), "b");
        assert!(s.get_named::<dyn Greeter>("a").is_none());
    }
}
