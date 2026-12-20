//! The typed event bus: broadcast (`emit` / `parallel`), `waterfall` and `ask` (bail).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::ctx::Ctx;
use crate::error::Result;
use crate::BoxFuture;

/// An event type. `NAME@VERSION` is its wire identity; `DURABLE` events are appended to `kernel_event_log`.
pub trait Event: Serialize + DeserializeOwned + Send + Sync + 'static {
    const NAME: &'static str;
    const VERSION: u32;
    const DURABLE: bool = false;
    /// A synthetic event from the owner's pipeline self-test (see [`crate::TEST_HEARS`]): never logged, heard
    /// only by the official rules engines and by the app's tap. Events without a `test` field are never tests.
    fn is_test(&self) -> bool {
        false
    }
}

/// An event that runs as a waterfall: each listener, ordered by prio, gets the value and returns it.
pub trait Waterfall: Event + Clone {}

/// An event that is asked: listeners, ordered by prio, may answer; the first `Some` wins.
pub trait Query: Event {
    type Answer: Send + 'static;
}

/// What a waterfall step returns: go on with a value, or stop the waterfall with it.
#[derive(Debug, Clone, PartialEq)]
pub enum Step<E> {
    Continue(E),
    Stop(E),
}

/// Handed to each waterfall step. `next.pass(v)` hands `v` to the next step; `next.stop(v)` ends the waterfall.
///
/// Steps do not call the rest of the chain themselves. That keeps every step under its own timeout and panic
/// guard, and lets the kernel fall back to the step's input when a step fails, without running later steps twice.
pub struct Next<E> {
    _p: PhantomData<fn(E)>,
}

impl<E> Next<E> {
    pub(crate) fn new() -> Self {
        Next { _p: PhantomData }
    }
    pub fn pass(self, v: E) -> Step<E> {
        Step::Continue(v)
    }
    pub fn stop(self, v: E) -> Step<E> {
        Step::Stop(v)
    }
}

/// A waterfall step function.
pub trait WaterfallFn<E: Waterfall>:
    Fn(Ctx, E, Next<E>) -> BoxFuture<'static, Result<Step<E>>> + Send + Sync + 'static
{
}
impl<E: Waterfall, F> WaterfallFn<E> for F where
    F: Fn(Ctx, E, Next<E>) -> BoxFuture<'static, Result<Step<E>>> + Send + Sync + 'static
{
}

/// An event value in flight: the typed value, and a way to get it as JSON for listeners of another type with
/// the same `NAME@VERSION` (WASM and process hosts listen with JSON).
#[derive(Clone)]
pub(crate) struct Payload {
    pub any: Arc<dyn Any + Send + Sync>,
    pub to_json: fn(&(dyn Any + Send + Sync)) -> Option<Value>,
    /// A self-test event ([`Event::is_test`], or `"test": true` in a JSON payload).
    pub test: bool,
}

pub(crate) fn to_json_of<E: Event>(a: &(dyn Any + Send + Sync)) -> Option<Value> {
    a.downcast_ref::<E>()
        .and_then(|e| serde_json::to_value(e).ok())
}

pub(crate) fn json_identity(a: &(dyn Any + Send + Sync)) -> Option<Value> {
    a.downcast_ref::<Value>().cloned()
}

impl Payload {
    pub(crate) fn typed<E: Event>(ev: E) -> Payload {
        let test = ev.is_test();
        Payload {
            any: Arc::new(ev),
            to_json: to_json_of::<E>,
            test,
        }
    }
    pub(crate) fn json(v: Value) -> Payload {
        let test = v.get("test") == Some(&Value::Bool(true));
        Payload {
            any: Arc::new(v),
            to_json: json_identity,
            test,
        }
    }
    /// The payload as `E`: the value itself, or decoded from JSON.
    pub(crate) fn get<E: Event>(&self) -> Option<Arc<E>> {
        match self.any.clone().downcast::<E>() {
            Ok(e) => Some(e),
            Err(any) => (self.to_json)(&*any)
                .and_then(|v| serde_json::from_value(v).ok())
                .map(Arc::new),
        }
    }
    pub(crate) fn get_json(&self) -> Option<Arc<Value>> {
        match self.any.clone().downcast::<Value>() {
            Ok(v) => Some(v),
            Err(any) => (self.to_json)(&*any).map(Arc::new),
        }
    }
}

pub(crate) type ListenerFn = Arc<dyn Fn(Ctx, Payload) -> BoxFuture<'static, ()> + Send + Sync>;

pub(crate) struct Listener {
    pub id: u64,
    pub ctx: Ctx,
    pub f: ListenerFn,
    /// Durable events reach this listener one at a time, in log order.
    pub order: Arc<InOrder>,
}

/// Tickets handed out when a durable event is dispatched; a handler runs when its ticket is served.
#[derive(Default)]
pub(crate) struct InOrder {
    next: std::sync::atomic::AtomicU64,
    serving: std::sync::atomic::AtomicU64,
    turn: tokio::sync::Notify,
}

impl InOrder {
    /// Called synchronously at dispatch, so tickets follow the event log.
    pub fn ticket(&self) -> u64 {
        self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }

    pub async fn wait(&self, ticket: u64) {
        loop {
            let turn = self.turn.notified();
            if self.serving.load(std::sync::atomic::Ordering::SeqCst) == ticket {
                return;
            }
            turn.await;
        }
    }

    pub fn done(&self) {
        self.serving
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.turn.notify_waiters();
    }
}

pub(crate) type StepFn<E> =
    Arc<dyn Fn(Ctx, E, Next<E>) -> BoxFuture<'static, Result<Step<E>>> + Send + Sync>;
pub(crate) type AnswerFn<Q> =
    Arc<dyn Fn(Ctx, Arc<Q>) -> BoxFuture<'static, Option<<Q as Query>::Answer>> + Send + Sync>;

pub(crate) struct Ordered<F> {
    pub id: u64,
    pub prio: i32,
    pub ctx: Ctx,
    pub f: F,
}

type ListenerList = Arc<Vec<Arc<Listener>>>;
type ListenerMap = HashMap<String, HashMap<u32, ListenerList>>;
type Chains = HashMap<TypeId, Box<dyn Any + Send + Sync>>;

#[derive(Default)]
pub(crate) struct Bus {
    listeners: RwLock<ListenerMap>,
    waterfalls: RwLock<Chains>,
    answers: RwLock<Chains>,
    next_id: AtomicU64,
}

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|p| p.into_inner())
}
fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|p| p.into_inner())
}

impl Bus {
    pub(crate) fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub(crate) fn add_listener(&self, name: &str, version: u32, l: Listener) {
        let mut map = write(&self.listeners);
        let slot = map
            .entry(name.to_string())
            .or_default()
            .entry(version)
            .or_default();
        let mut v: Vec<Arc<Listener>> = slot.iter().cloned().collect();
        v.push(Arc::new(l));
        *slot = Arc::new(v);
    }

    pub(crate) fn remove_listener(&self, name: &str, version: u32, id: u64) {
        let mut map = write(&self.listeners);
        if let Some(by_v) = map.get_mut(name) {
            if let Some(slot) = by_v.get_mut(&version) {
                let v: Vec<Arc<Listener>> = slot.iter().filter(|l| l.id != id).cloned().collect();
                if v.is_empty() {
                    by_v.remove(&version);
                } else {
                    *slot = Arc::new(v);
                }
            }
            if by_v.is_empty() {
                map.remove(name);
            }
        }
    }

    /// A snapshot of the listeners of `name@version`.
    pub(crate) fn listeners(&self, name: &str, version: u32) -> Option<ListenerList> {
        read(&self.listeners).get(name)?.get(&version).cloned()
    }

    /// Listeners, waterfall steps and answerers registered by `plugin`.
    pub(crate) fn count_for(&self, plugin: &str) -> usize {
        let l: usize = read(&self.listeners)
            .values()
            .flat_map(|m| m.values())
            .map(|v| v.iter().filter(|l| l.ctx.id() == plugin).count())
            .sum();
        l + self.chain_owners(&self.waterfalls, plugin) + self.chain_owners(&self.answers, plugin)
    }

    fn chain_owners(&self, chains: &RwLock<Chains>, plugin: &str) -> usize {
        // Chains are type-erased; each stores its owners next to it for counting.
        read(chains)
            .values()
            .filter_map(|b| b.downcast_ref::<ChainOwners>())
            .map(|o| o.0.iter().filter(|(_, p)| p.as_ref() == plugin).count())
            .sum()
    }

    pub(crate) fn add_step<E: Waterfall>(&self, step: Ordered<StepFn<E>>) {
        add_ordered(&self.waterfalls, step);
    }
    pub(crate) fn remove_step<E: Waterfall>(&self, id: u64) {
        remove_ordered::<StepFn<E>>(&self.waterfalls, id);
    }
    pub(crate) fn steps<E: Waterfall>(&self) -> Arc<Vec<Arc<Ordered<StepFn<E>>>>> {
        get_ordered(&self.waterfalls)
    }

    pub(crate) fn add_answer<Q: Query>(&self, a: Ordered<AnswerFn<Q>>) {
        add_ordered(&self.answers, a);
    }
    pub(crate) fn remove_answer<Q: Query>(&self, id: u64) {
        remove_ordered::<AnswerFn<Q>>(&self.answers, id);
    }
    pub(crate) fn answerers<Q: Query>(&self) -> Arc<Vec<Arc<Ordered<AnswerFn<Q>>>>> {
        get_ordered(&self.answers)
    }
}

/// Owners of the entries of one chain, kept under a separate key so counting does not need the type.
struct ChainOwners(Vec<(u64, Arc<str>)>);

type OrderedList<F> = Arc<Vec<Arc<Ordered<F>>>>;

fn owners_key<F: 'static>() -> TypeId {
    TypeId::of::<(ChainOwners, F)>()
}

fn add_ordered<F: Send + Sync + 'static>(chains: &RwLock<Chains>, item: Ordered<F>) {
    let mut map = write(chains);
    let owner = (item.id, Arc::<str>::from(item.ctx.id()));
    let list = map
        .entry(TypeId::of::<F>())
        .or_insert_with(|| Box::new(OrderedList::<F>::default()))
        .downcast_mut::<OrderedList<F>>()
        .expect("chain type");
    let mut v: Vec<Arc<Ordered<F>>> = list.iter().cloned().collect();
    v.push(Arc::new(item));
    // Stable: equal prios keep registration order.
    v.sort_by_key(|o| o.prio);
    *list = Arc::new(v);
    let owners = map
        .entry(owners_key::<F>())
        .or_insert_with(|| Box::new(ChainOwners(Vec::new())))
        .downcast_mut::<ChainOwners>()
        .expect("owners type");
    owners.0.push(owner);
}

fn remove_ordered<F: Send + Sync + 'static>(chains: &RwLock<Chains>, id: u64) {
    let mut map = write(chains);
    if let Some(list) = map
        .get_mut(&TypeId::of::<F>())
        .and_then(|b| b.downcast_mut::<OrderedList<F>>())
    {
        let v: Vec<Arc<Ordered<F>>> = list.iter().filter(|o| o.id != id).cloned().collect();
        *list = Arc::new(v);
    }
    if let Some(owners) = map
        .get_mut(&owners_key::<F>())
        .and_then(|b| b.downcast_mut::<ChainOwners>())
    {
        owners.0.retain(|(i, _)| *i != id);
    }
}

fn get_ordered<F: Send + Sync + 'static>(chains: &RwLock<Chains>) -> OrderedList<F> {
    read(chains)
        .get(&TypeId::of::<F>())
        .and_then(|b| b.downcast_ref::<OrderedList<F>>())
        .cloned()
        .unwrap_or_default()
}
