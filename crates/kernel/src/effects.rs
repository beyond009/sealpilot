//! The effect tree. Everything a plugin registers records an undo on a scope; disposing the scope undoes it all.
//!
//! Dispose order: child scopes first (last created first), then the scope's own undos (last registered first).
//! A failing (panicking) undo is logged and the dispose goes on.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::error::KernelError;

pub(crate) type Undo = Box<dyn FnOnce() + Send + 'static>;

enum Entry {
    Undo { id: u64, label: String, undo: Undo },
    Child(Scope),
}

/// Counts live effects for one plugin, across all its scopes.
#[derive(Default, Debug)]
pub(crate) struct EffectCounter {
    live: AtomicUsize,
}

impl EffectCounter {
    pub(crate) fn get(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }
}

struct ScopeInner {
    plugin: Arc<str>,
    entries: Mutex<Vec<Entry>>,
    disposed: AtomicBool,
    counter: Arc<EffectCounter>,
    parent: Option<Weak<ScopeInner>>,
}

/// A node of the effect tree.
#[derive(Clone)]
pub struct Scope(Arc<ScopeInner>);

static NEXT_EFFECT: AtomicU64 = AtomicU64::new(1);

/// Identifies one registered undo, so it can be run early with [`Scope::undo_now`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectId(u64);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn run_undo(plugin: &str, label: &str, undo: Undo, counter: &EffectCounter) {
    if catch_unwind(AssertUnwindSafe(undo)).is_err() {
        tracing::error!(
            plugin,
            effect = label,
            "an effect's undo panicked; dispose continues"
        );
    }
    counter.live.fetch_sub(1, Ordering::SeqCst);
}

impl Scope {
    pub(crate) fn root(plugin: Arc<str>, counter: Arc<EffectCounter>) -> Scope {
        Scope(Arc::new(ScopeInner {
            plugin,
            entries: Mutex::new(Vec::new()),
            disposed: AtomicBool::new(false),
            counter,
            parent: None,
        }))
    }

    /// A child scope. It is disposed with this one, or on its own with [`Scope::dispose`].
    pub fn child(&self) -> Result<Scope, KernelError> {
        let child = Scope(Arc::new(ScopeInner {
            plugin: self.0.plugin.clone(),
            entries: Mutex::new(Vec::new()),
            disposed: AtomicBool::new(false),
            counter: self.0.counter.clone(),
            parent: Some(Arc::downgrade(&self.0)),
        }));
        let mut entries = lock(&self.0.entries);
        if self.is_disposed() {
            return Err(KernelError::Disposed);
        }
        entries.push(Entry::Child(child.clone()));
        Ok(child)
    }

    /// Records an undo. On a disposed scope the undo runs at once and [`KernelError::Disposed`] is returned.
    pub fn add(
        &self,
        label: impl Into<String>,
        undo: impl FnOnce() + Send + 'static,
    ) -> Result<EffectId, KernelError> {
        let id = NEXT_EFFECT.fetch_add(1, Ordering::Relaxed);
        let label = label.into();
        let undo: Undo = Box::new(undo);
        {
            let mut entries = lock(&self.0.entries);
            if !self.is_disposed() {
                self.0.counter.live.fetch_add(1, Ordering::SeqCst);
                entries.push(Entry::Undo { id, label, undo });
                return Ok(EffectId(id));
            }
        }
        self.0.counter.live.fetch_add(1, Ordering::SeqCst);
        run_undo(&self.0.plugin, &label, undo, &self.0.counter);
        Err(KernelError::Disposed)
    }

    /// Runs one undo now and forgets it. Returns false when it already ran.
    pub fn undo_now(&self, id: EffectId) -> bool {
        let found = {
            let mut entries = lock(&self.0.entries);
            let pos = entries
                .iter()
                .position(|e| matches!(e, Entry::Undo { id: x, .. } if *x == id.0));
            pos.map(|i| entries.remove(i))
        };
        match found {
            Some(Entry::Undo { label, undo, .. }) => {
                run_undo(&self.0.plugin, &label, undo, &self.0.counter);
                true
            }
            _ => false,
        }
    }

    /// Forgets an undo without running it (the effect ended on its own). Returns false when it was not there.
    pub(crate) fn forget(&self, id: EffectId) -> bool {
        let mut entries = lock(&self.0.entries);
        let pos = entries
            .iter()
            .position(|e| matches!(e, Entry::Undo { id: x, .. } if *x == id.0));
        match pos {
            Some(i) => {
                entries.remove(i);
                self.0.counter.live.fetch_sub(1, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    pub fn is_disposed(&self) -> bool {
        self.0.disposed.load(Ordering::SeqCst)
    }

    /// Undoes everything in this scope and its children. Idempotent.
    pub fn dispose(&self) {
        let entries = {
            let mut entries = lock(&self.0.entries);
            if self.0.disposed.swap(true, Ordering::SeqCst) {
                return;
            }
            std::mem::take(&mut *entries)
        };
        let mut children = Vec::new();
        let mut undos = Vec::new();
        for e in entries {
            match e {
                Entry::Child(c) => children.push(c),
                Entry::Undo { label, undo, .. } => undos.push((label, undo)),
            }
        }
        for c in children.into_iter().rev() {
            c.dispose();
        }
        for (label, undo) in undos.into_iter().rev() {
            run_undo(&self.0.plugin, &label, undo, &self.0.counter);
        }
        // Leave the parent's list, so a parent that forks often does not keep dead children.
        if let Some(parent) = self.0.parent.as_ref().and_then(Weak::upgrade) {
            let mut entries = lock(&parent.entries);
            entries.retain(|e| !matches!(e, Entry::Child(c) if Arc::ptr_eq(&c.0, &self.0)));
        }
    }

    /// Labels of the live undos in this scope and its children, depth first, in registration order.
    pub fn describe(&self) -> Vec<String> {
        let entries = lock(&self.0.entries);
        let mut out = Vec::new();
        for e in entries.iter() {
            match e {
                Entry::Undo { label, .. } => out.push(label.clone()),
                Entry::Child(c) => {
                    out.extend(c.describe().into_iter().map(|l| format!("child/{l}")))
                }
            }
        }
        out
    }

    /// Live effects of the whole plugin (all scopes that share this scope's counter).
    pub fn live_effects(&self) -> usize {
        self.0.counter.get()
    }

    pub(crate) fn same(&self, other: &Scope) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> Scope {
        Scope::root("t.x".into(), Arc::new(EffectCounter::default()))
    }

    #[test]
    fn dispose_is_lifo_children_first() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let s = root();
        let l = log.clone();
        s.add("a", move || l.lock().unwrap().push("a")).unwrap();
        let c = s.child().unwrap();
        let l = log.clone();
        c.add("c1", move || l.lock().unwrap().push("c1")).unwrap();
        let l = log.clone();
        c.add("c2", move || l.lock().unwrap().push("c2")).unwrap();
        let l = log.clone();
        s.add("b", move || l.lock().unwrap().push("b")).unwrap();
        assert_eq!(s.live_effects(), 4);
        assert_eq!(s.describe(), vec!["a", "child/c1", "child/c2", "b"]);
        s.dispose();
        assert_eq!(*log.lock().unwrap(), vec!["c2", "c1", "b", "a"]);
        assert_eq!(s.live_effects(), 0);
        s.dispose();
        assert_eq!(log.lock().unwrap().len(), 4);
    }

    #[test]
    fn panicking_undo_does_not_stop_dispose() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let s = root();
        let l = log.clone();
        s.add("first", move || l.lock().unwrap().push("first"))
            .unwrap();
        s.add("boom", || panic!("undo failed")).unwrap();
        let l = log.clone();
        s.add("last", move || l.lock().unwrap().push("last"))
            .unwrap();
        s.dispose();
        assert_eq!(*log.lock().unwrap(), vec!["last", "first"]);
        assert_eq!(s.live_effects(), 0);
    }

    #[test]
    fn add_after_dispose_runs_undo_at_once() {
        let s = root();
        s.dispose();
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        let err = s
            .add("late", move || r.store(true, Ordering::SeqCst))
            .unwrap_err();
        assert_eq!(err, KernelError::Disposed);
        assert!(ran.load(Ordering::SeqCst));
        assert_eq!(s.live_effects(), 0);
        assert!(s.child().is_err());
    }

    #[test]
    fn child_dispose_alone_and_undo_now() {
        let s = root();
        let c = s.child().unwrap();
        c.add("x", || {}).unwrap();
        let id = s.add("y", || {}).unwrap();
        c.dispose();
        assert_eq!(s.describe(), vec!["y"]);
        assert!(s.undo_now(id));
        assert!(!s.undo_now(id));
        assert_eq!(s.live_effects(), 0);
        let id = s.add("z", || panic!("must not run")).unwrap();
        assert!(s.forget(id));
        s.dispose();
        assert_eq!(s.live_effects(), 0);
    }
}
