//! Values that tasks share besides channels and `Mutex`: limits, broadcasts and shared maps.
//!
//! Waiting goes through the hub, as everywhere, so that cancelling works and a program that waits for itself is noticed.
//! Nothing may be dropped while the hub is locked, because that can need the same lock.

use super::turns::Wait;
use super::*;
use crate::tasks::{Parcel, SenderEnd, channel};
use crate::value::Plain;
use std::collections::BTreeMap;
use std::sync::Mutex;

#[derive(Clone)]
pub(crate) enum Shared<'a> {
    Limit(Arc<Limit>),
    Broadcast(Arc<Broadcast<'a>>),
    Map(Arc<SharedMap<'a>>),
}

/// How many more tasks can go in.
pub(crate) struct Limit {
    free: Mutex<i64>,
}

pub(crate) struct Broadcast<'a> {
    capacity: usize,
    /// One channel for each receiver, or `None` once it is closed.
    ends: Mutex<Option<Vec<Arc<SenderEnd<'a>>>>>,
}

pub(crate) struct SharedMap<'a> {
    inner: Mutex<Entries<'a>>,
}

#[derive(Default)]
struct Entries<'a> {
    /// Where each key is. Later keys have higher places.
    places: HashMap<Plain<'a>, u64>,
    entries: BTreeMap<u64, (Plain<'a>, Parcel<'a>)>,
    next: u64,
    /// The code that is changing a key at the moment.
    holders: HashMap<Plain<'a>, Arc<Token>>,
}

impl<'a> Entries<'a> {
    fn get(&self, key: &Plain<'a>) -> Option<Parcel<'a>> {
        self.places.get(key).map(|place| self.entries[place].1.clone())
    }
    /// Gives the old value, which must be dropped later.
    fn set(&mut self, key: &Plain<'a>, value: Parcel<'a>) -> Option<Parcel<'a>> {
        if let Some(entry) = self.places.get(key).and_then(|place| self.entries.get_mut(place)) {
            return Some(std::mem::replace(&mut entry.1, value));
        }
        self.places.insert(key.clone(), self.next);
        self.entries.insert(self.next, (key.clone(), value));
        self.next += 1;
        None
    }
}

impl Shared<'_> {
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Shared::Limit(a), Shared::Limit(b)) => Arc::ptr_eq(a, b),
            (Shared::Broadcast(a), Shared::Broadcast(b)) => Arc::ptr_eq(a, b),
            (Shared::Map(a), Shared::Map(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
    /// The group in the library.
    pub fn group(&self) -> &'static str {
        match self {
            Shared::Limit(_) => "Limit",
            Shared::Broadcast(_) => "Broadcast",
            Shared::Map(_) => "SharedMap",
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

const LOST: &str = "this uses a value that belongs to one task; this is a bug in Sorrel";

impl<'a> Machine<'a, '_> {
    pub fn make_limit(&mut self, most: i64, span: Span) -> Eval<'a> {
        if most < 1 {
            return crash(span, format!("a limit is at least 1, and this is {most}"));
        }
        Ok(Value::Shared(Shared::Limit(Arc::new(Limit { free: Mutex::new(most) }))))
    }

    pub fn make_broadcast(&mut self, capacity: i64, span: Span) -> Eval<'a> {
        if !(1..=1_000_000).contains(&capacity) {
            return crash(span, format!("the capacity of a broadcast is from 1 to 1000000, and this is {capacity}"));
        }
        Ok(Value::Shared(Shared::Broadcast(Arc::new(Broadcast { capacity: capacity as usize, ends: Mutex::new(Some(Vec::new())) }))))
    }

    pub fn make_shared_map(&mut self) -> Value<'a> {
        Value::Shared(Shared::Map(Arc::new(SharedMap { inner: Mutex::default() })))
    }

    pub fn call_shared(&mut self, shared: &Shared<'a>, name: &str, first: Value<'a>, second: Value<'a>, span: Span) -> Eval<'a> {
        match shared {
            Shared::Limit(limit) => self.call_limit(limit, &first, span),
            Shared::Broadcast(broadcast) => self.call_broadcast(broadcast, name, &first, span),
            Shared::Map(map) => self.call_shared_map(map, name, &first, &second, span),
        }
    }

    fn call_limit(&mut self, limit: &Limit, work: &Value<'a>, span: Span) -> Eval<'a> {
        let entered = self.wait(Wait::Tasks, |_| {
            let mut free = locked(&limit.free);
            (*free > 0).then(|| *free -= 1)
        });
        if let Err(halt) = entered {
            return self.halted(halt, span);
        }
        let result = self.call_value(work, Vec::new(), span);
        self.hub.look(|| {
            *locked(&limit.free) += 1;
            Some(())
        });
        result
    }

    fn call_broadcast(&mut self, broadcast: &Broadcast<'a>, name: &str, value: &Value<'a>, span: Span) -> Eval<'a> {
        match name {
            "receiver" => {
                let (sender, receiver) = channel(self.hub.clone(), broadcast.capacity);
                // If it is closed, the sender is dropped here, which ends the new channel at once.
                if let Some(ends) = &mut *locked(&broadcast.ends) {
                    ends.push(sender);
                }
                Ok(Value::Receiver(receiver))
            }
            "close" => {
                let ends = locked(&broadcast.ends).take();
                // Receivers still get what is waiting for them.
                drop(ends);
                self.hub.poke();
                Ok(Value::Void)
            }
            _ => {
                let Some(parcel) = Parcel::pack(value) else { return crash(span, LOST) };
                let mut gone = Vec::new();
                // To all in one go, so that every receiver gets the values of several senders in the same order.
                let sent = self.wait(Wait::Tasks, |_| {
                    let mut ends = locked(&broadcast.ends);
                    let Some(ends) = &mut *ends else { return Some(false) };
                    if ends.iter().any(|end| end.is_full()) {
                        return None;
                    }
                    let (open, closed) = std::mem::take(ends).into_iter().partition(|end| end.has_receivers());
                    *ends = open;
                    gone = closed;
                    for end in ends.iter() {
                        end.send(&mut Some(parcel.clone()));
                    }
                    Some(true)
                });
                drop(gone);
                match sent {
                    Ok(true) => Ok(Value::Void),
                    Ok(false) => crash(span, "this broadcast is closed, so nothing can be sent"),
                    Err(halt) => self.halted(halt, span),
                }
            }
        }
    }

    fn call_shared_map(&mut self, map: &SharedMap<'a>, name: &str, key: &Value<'a>, value: &Value<'a>, span: Span) -> Eval<'a> {
        match name {
            "length" => return Ok(Value::Int(locked(&map.inner).places.len() as i64)),
            "to_map" => {
                let entries: Vec<_> = locked(&map.inner).entries.values().cloned().collect();
                let mut all = Table::default();
                entries.into_iter().for_each(|(key, value)| all.set(key.value(), value.unpack()));
                return Ok(Value::Map(Arc::new(all)));
            }
            _ => {}
        }
        // What can be a key never holds a closure.
        let Some(key) = Plain::new(key) else { return crash(span, LOST) };
        if name == "get" {
            let found = locked(&map.inner).get(&key);
            return Ok(found.map_or(Value::None, |v| v.unpack()));
        }
        let is_held = |token: &Arc<Token>| locked(&map.inner).holders.get(&key).is_some_and(|holder| token.is_inside(holder));
        if is_held(&self.token) {
            return crash(span, "this key is already being changed by the code around this, so it would wait for itself");
        }
        if name == "update" {
            // Everything that the change does, also in tasks that it starts, is known by this token.
            let own = Token::new(Some(self.token.clone()));
            let entered = self.wait(Wait::Tasks, |_| {
                let mut inner = locked(&map.inner);
                (!inner.holders.contains_key(&key)).then(|| {
                    inner.holders.insert(key.clone(), own.clone());
                })
            });
            if let Err(halt) = entered {
                return self.halted(halt, span);
            }
            let old = locked(&map.inner).get(&key).map_or(Value::None, |v| v.unpack());
            let outer = std::mem::replace(&mut self.token, own);
            let result = self.call_value(value, vec![old], span);
            self.token = outer;
            let packed = result.as_ref().ok().map(Parcel::pack);
            let is_lost = matches!(packed, Some(None));
            let _old = self.hub.look(|| {
                let mut inner = locked(&map.inner);
                let holder = inner.holders.remove(&key);
                Some((holder, packed.flatten().and_then(|new| inner.set(&key, new))))
            });
            result?;
            return if is_lost { crash(span, LOST) } else { Ok(Value::Void) };
        }
        let mut new = None;
        if name == "set" {
            new = Parcel::pack(value);
            if new.is_none() {
                return crash(span, LOST);
            }
        }
        let changed = self.wait(Wait::Tasks, |_| {
            let mut inner = locked(&map.inner);
            if inner.holders.contains_key(&key) {
                return None;
            }
            Some(match new.take() {
                Some(new) => (None, inner.set(&key, new)),
                None => {
                    let place = inner.places.remove_entry(&key);
                    let entry = place.as_ref().and_then(|(_, place)| inner.entries.remove(place));
                    let (own_key, value) = entry.unzip();
                    (Some((place, own_key)), value)
                }
            })
        });
        match changed {
            Ok(_old) => Ok(Value::Void),
            Err(halt) => self.halted(halt, span),
        }
    }
}
