//! Frees objects that refer to each other in a circle, which counting references alone never frees.
//!
//! Every circle goes through a field of an entity, a variable that a closure captured, or a buffer, because all other
//! values are immutable. So it is enough to start from entities, closures and buffers. For each object found from there, a search counts the
//! references that come from the others. An object with more references than that is used from outside, by a variable
//! for example, and so is everything it leads to. The rest can never be reached again.
//!
//! A search takes many small steps, and the program changes things between them. So what it finds is only a guess. It
//! splits this into groups that do not refer to each other, and checks each group again in one go before freeing it.
//! Only that check has to be right. What it misses is found by a later search, because garbage never changes.
//!
//! A reference that this code does not know about only keeps an object alive.

use super::*;
use std::cell::RefCell;

/// How a search is spread out. Work is counted in values looked at.
#[derive(Clone, Copy)]
struct Pace {
    /// How many new objects are worth a search.
    few: usize,
    /// How much work a step does.
    step: usize,
    /// How much work each new object adds while a search is going on. A search needs about 60 for each object there is,
    /// so it ends before there are many more.
    rate: usize,
}
const PACE: Pace = Pace { few: 1024, step: 1024, rate: 256 };

/// How much of a long list is looked at in one go.
const PIECE: usize = 256;

/// Known objects, in the order in which they were made. They are kept in pieces, to go through them in steps.
pub(super) struct Herd<T> {
    pieces: Vec<Vec<Weak<T>>>,
    len: usize,
}

impl<T> Herd<T> {
    pub fn new() -> Self {
        Herd { pieces: Vec::new(), len: 0 }
    }
    pub fn iter(&self) -> impl Iterator<Item = &Weak<T>> {
        self.pieces.iter().flatten()
    }
    pub fn push(&mut self, object: &Rc<T>) {
        match self.pieces.last_mut() {
            Some(last) if last.len() < PIECE => last.push(Rc::downgrade(object)),
            _ => self.pieces.push(vec![Rc::downgrade(object)]),
        }
        self.len += 1;
    }
    pub fn clear(&mut self) {
        *self = Self::new();
    }
    fn piece(&self, i: usize) -> impl Iterator<Item = Rc<T>> {
        self.pieces.get(i).into_iter().flatten().filter_map(Weak::upgrade)
    }
    /// Forgets the objects in a piece that are gone. Returns which piece is next, and how many objects this one had.
    fn tidy(&mut self, i: usize) -> (usize, usize) {
        let before = self.pieces[i].len();
        self.pieces[i].retain(|o| o.strong_count() > 0);
        self.len -= before - self.pieces[i].len();
        if i > 0 && self.pieces[i - 1].len() + self.pieces[i].len() <= PIECE {
            let mut piece = self.pieces.remove(i);
            self.pieces[i - 1].append(&mut piece);
            return (i, before);
        }
        (i + 1, before)
    }
}

/// An object that can hold others.
enum Node<'a> {
    Entity(Rc<Entity<'a>>),
    Func(Rc<Func<'a>>),
    Slot(Slot<'a>),
    Parts(Rc<Parts<'a>>),
    Map(Rc<Table<'a>>),
    Buffer(Rc<Buffer<'a>>),
    Entry(Rc<(Value<'a>, Value<'a>)>),
    Distinct(Rc<Value<'a>>),
    Task(Rc<Started<'a>>),
}

/// The same, without keeping it alive. Its address is not used again as long as this exists.
enum Faint<'a> {
    Entity(Weak<Entity<'a>>),
    Func(Weak<Func<'a>>),
    Slot(Weak<RefCell<Value<'a>>>),
    Parts(Weak<Parts<'a>>),
    Map(Weak<Table<'a>>),
    Buffer(Weak<Buffer<'a>>),
    Entry(Weak<(Value<'a>, Value<'a>)>),
    Distinct(Weak<Value<'a>>),
    Task(Weak<Started<'a>>),
}

/// Does the same for every kind of node.
macro_rules! each_kind {
    ($node:expr, $kind:ident, $rc:ident => $result:expr) => {
        match $node {
            $kind::Entity($rc) => $result,
            $kind::Func($rc) => $result,
            $kind::Slot($rc) => $result,
            $kind::Parts($rc) => $result,
            $kind::Map($rc) => $result,
            $kind::Buffer($rc) => $result,
            $kind::Entry($rc) => $result,
            $kind::Distinct($rc) => $result,
            $kind::Task($rc) => $result,
        }
    };
}

impl<'a> Faint<'a> {
    fn upgrade(&self) -> Option<Node<'a>> {
        Some(match self {
            Faint::Entity(weak) => Node::Entity(weak.upgrade()?),
            Faint::Func(weak) => Node::Func(weak.upgrade()?),
            Faint::Slot(weak) => Node::Slot(weak.upgrade()?),
            Faint::Parts(weak) => Node::Parts(weak.upgrade()?),
            Faint::Map(weak) => Node::Map(weak.upgrade()?),
            Faint::Buffer(weak) => Node::Buffer(weak.upgrade()?),
            Faint::Entry(weak) => Node::Entry(weak.upgrade()?),
            Faint::Distinct(weak) => Node::Distinct(weak.upgrade()?),
            Faint::Task(weak) => Node::Task(weak.upgrade()?),
        })
    }
    fn count(&self) -> usize {
        each_kind!(self, Faint, weak => weak.strong_count())
    }
}

impl<'a> Node<'a> {
    fn of(value: &Value<'a>) -> Option<Self> {
        Some(match value {
            Value::Entity(entity) => Node::Entity(entity.clone()),
            Value::Func(func) => Node::Func(func.clone()),
            Value::List(parts) | Value::Tuple(parts) | Value::Data(_, parts) | Value::Enum(_, _, parts) => Node::Parts(parts.clone()),
            Value::Map(map) | Value::Set(map) => Node::Map(map.clone()),
            Value::Buffer(buffer) => Node::Buffer(buffer.clone()),
            Value::Entry(entry) => Node::Entry(entry.clone()),
            Value::Distinct(_, inner) => Node::Distinct(inner.clone()),
            Value::Task(started) => Node::Task(started.clone()),
            // Listed in full, so that a new kind of value is not forgotten here.
            Value::Void | Value::None | Value::Bool(_) | Value::Int(_) | Value::Sized(..) | Value::Float(_) | Value::Decimal(_) => return None,
            Value::Date(_) | Value::Str(_) | Value::Bytes(_) | Value::Char(_) | Value::Id(..) | Value::Pointer(_) => return None,
            // Threads share only copies, so these never lead back to an object of this one.
            Value::Scope(_) | Value::Sender(_) | Value::Receiver(_) | Value::Mutex(_) | Value::Atomic(_) | Value::File(_) => return None,
        })
    }

    fn address(&self) -> usize {
        each_kind!(self, Node, rc => Rc::as_ptr(rc) as usize)
    }
    fn count(&self) -> usize {
        each_kind!(self, Node, rc => Rc::strong_count(rc))
    }
    fn faint(&self) -> Faint<'a> {
        match self {
            Node::Entity(rc) => Faint::Entity(Rc::downgrade(rc)),
            Node::Func(rc) => Faint::Func(Rc::downgrade(rc)),
            Node::Slot(rc) => Faint::Slot(Rc::downgrade(rc)),
            Node::Parts(rc) => Faint::Parts(Rc::downgrade(rc)),
            Node::Map(rc) => Faint::Map(Rc::downgrade(rc)),
            Node::Buffer(rc) => Faint::Buffer(Rc::downgrade(rc)),
            Node::Entry(rc) => Faint::Entry(Rc::downgrade(rc)),
            Node::Distinct(rc) => Faint::Distinct(Rc::downgrade(rc)),
            Node::Task(rc) => Faint::Task(Rc::downgrade(rc)),
        }
    }

    /// Passes on the references it holds, starting at place `from` of a list or map, and at most `most` places of it.
    /// Returns how much there was to look at, and where to go on if that was not all. Gives none if it is being changed.
    fn each(&self, from: usize, most: usize, found: &mut impl FnMut(Node<'a>)) -> Option<(usize, Option<usize>)> {
        let mut seen = 1;
        let mut look = |value: &Value<'a>| {
            seen += 1;
            if let Some(node) = Node::of(value) {
                found(node);
            }
        };
        let mut next = None;
        let mut piece = |len: usize| {
            let end = from.saturating_add(most).min(len);
            next = (end < len).then_some(end);
            from.min(end)..end
        };
        match self {
            Node::Entity(entity) => {
                entity.fields.try_borrow().ok()?.iter().for_each(&mut look);
                entity.tables.try_borrow().ok()?.iter().for_each(|t| look(&Value::List(t.clone())));
            }
            Node::Func(func) => match &**func {
                Func::Closure { env, .. } => {
                    env.this.iter().for_each(&mut look);
                    seen += env.vars.len();
                    env.vars.iter().for_each(|(_, slot)| found(Node::Slot(slot.clone())));
                }
                Func::Declared(_, this) => this.iter().for_each(look),
                Func::Library(_, _, this, _) => look(this),
            },
            Node::Slot(slot) => look(&*slot.try_borrow().ok()?),
            Node::Parts(parts) => parts[piece(parts.len())].iter().for_each(look),
            // Keys come twice, because a map or set keeps them in two places.
            Node::Map(map) => map.entries[piece(map.entries.len())].iter().for_each(|(k, v)| [k, k, v].into_iter().for_each(&mut look)),
            Node::Entry(entry) => [&entry.0, &entry.1].into_iter().for_each(look),
            Node::Distinct(inner) => look(inner),
            Node::Buffer(buffer) => look(&Value::List(buffer.items.try_borrow().ok()?.clone())),
            // The result or error of a task on this thread.
            Node::Task(started) => started.kept.try_borrow().ok()?.iter().for_each(|kept| look(kept.as_ref().unwrap_or_else(|e| e))),
        }
        Some((seen, next))
    }
}

/// What a search knows about an object.
struct Spot<'a> {
    node: Faint<'a>,
    /// How many references to it come from others.
    inside: u32,
    used: bool,
    /// In the group that is being checked.
    checked: bool,
    /// Leads to the spot that stands for its group.
    parent: u32,
    /// The next one in its group. The last leads back to the first.
    ring: u32,
}

const SPOTS: usize = 1024;
const SHARDS: usize = 256;

/// The objects that a search has found. Growing one long list would take long at once, so this is in pieces.
#[derive(Default)]
struct Spots<'a> {
    pieces: Vec<Vec<Spot<'a>>>,
    len: usize,
    places: Vec<HashMap<usize, u32>>,
}

impl<'a> std::ops::Index<usize> for Spots<'a> {
    type Output = Spot<'a>;
    fn index(&self, i: usize) -> &Spot<'a> {
        &self.pieces[i / SPOTS][i % SPOTS]
    }
}
impl std::ops::IndexMut<usize> for Spots<'_> {
    fn index_mut(&mut self, i: usize) -> &mut Self::Output {
        &mut self.pieces[i / SPOTS][i % SPOTS]
    }
}

impl<'a> Spots<'a> {
    fn shard(address: usize) -> usize {
        ((address as u64 >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize
    }
    fn find(&self, node: &Node<'a>) -> Option<usize> {
        let address = node.address();
        self.places.get(Self::shard(address))?.get(&address).map(|&i| i as usize)
    }
    fn find_unused(&self, node: &Node<'a>) -> Option<usize> {
        self.find(node).filter(|&i| !self[i].used)
    }
    /// Where a node is. A new one is added. Gives none if there are too many.
    fn add(&mut self, node: &Node<'a>) -> Option<usize> {
        if self.places.is_empty() {
            self.places.resize_with(SHARDS, HashMap::new);
        }
        let address = node.address();
        let new = u32::try_from(self.len).ok()?;
        let i = *self.places[Self::shard(address)].entry(address).or_insert(new);
        if i == new {
            if self.len.is_multiple_of(SPOTS) {
                self.pieces.push(Vec::with_capacity(SPOTS));
            }
            let spot = Spot { node: node.faint(), inside: 0, used: false, checked: false, parent: i, ring: i };
            self.pieces[self.len / SPOTS].push(spot);
            self.len += 1;
        }
        Some(i as usize)
    }
    /// The spot that stands for the group of another.
    fn top(&mut self, mut i: usize) -> usize {
        while self[i].parent as usize != i {
            let parent = self[i].parent as usize;
            self[i].parent = self[parent].parent;
            i = self[i].parent as usize;
        }
        i
    }
    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.top(a), self.top(b));
        if a != b {
            // The older one stands for both, which keeps the way to it short in practice.
            self[a.max(b)].parent = a.min(b) as u32;
            let (next_a, next_b) = (self[a].ring, self[b].ring);
            (self[a].ring, self[b].ring) = (next_b, next_a);
        }
    }
}

/// The objects that a search starts from.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Entities,
    Closures,
    Buffers,
}

impl Kind {
    fn next(self) -> Option<Kind> {
        match self {
            Kind::Entities => Some(Kind::Closures),
            Kind::Closures => Some(Kind::Buffers),
            Kind::Buffers => None,
        }
    }
}

/// What the next step does.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// Nothing until there are enough new objects.
    Rest,
    /// Forgets objects that are gone. Then a search follows if enough are left.
    Tidy { kind: Kind, piece: usize },
    /// Takes up all known objects.
    Gather { kind: Kind, piece: usize },
    /// Counts references. The first time, it also finds what the known objects lead to. The second time looks only at
    /// what seems unused, which leaves out most of what the program was busy with the first time.
    Count { again: bool, at: usize, from: usize },
    /// Finds objects with references from outside.
    Judge { again: bool, at: usize },
    /// Marks what those lead to.
    Spread { again: bool, from: usize },
    /// Puts unused objects that refer to each other in one group.
    Group { at: usize, from: usize },
    /// Checks each group and empties it.
    Check { at: usize },
    /// Drops what was in the groups, and then what the search knew.
    Drop,
    /// Forgets the objects that were freed.
    Finish { kind: Kind, piece: usize },
}

pub(super) struct Circles<'a> {
    pace: Pace,
    closures: Herd<Func<'a>>,
    buffers: Herd<Buffer<'a>>,
    phase: Phase,
    /// How much work is due.
    due: usize,
    /// When this many objects are known, it is time to see how many still exist.
    tidy_at: usize,
    /// How many objects were left of those that the last search took up.
    left: usize,
    /// How many new ones there must be before the next. It grows with the work of a search, to keep the total in proportion.
    wait: usize,
    /// Fewer new ones are enough while the program waits for its user.
    is_idle: bool,
    work: usize,
    /// How many entities, closures and buffers the search has taken up and not freed.
    kept: usize,
    spots: Spots<'a>,
    /// Used objects whose references are still to be followed.
    waiting: Vec<u32>,
    /// What garbage held, and the objects themselves.
    held: Vec<Parts<'a>>,
    empty: Vec<Node<'a>>,
}

impl<'a> Circles<'a> {
    pub fn new() -> Self {
        Self::with(PACE)
    }

    fn with(pace: Pace) -> Self {
        Circles {
            pace,
            closures: Herd::new(),
            buffers: Herd::new(),
            phase: Phase::Rest,
            due: 0,
            tidy_at: pace.few,
            left: 0,
            wait: pace.few,
            is_idle: false,
            work: 0,
            kept: 0,
            spots: Spots::default(),
            waiting: Vec::new(),
            held: Vec::new(),
            empty: Vec::new(),
        }
    }

    /// Does about this much work, or less if the search ends.
    fn step(&mut self, entities: &mut Herd<Entity<'a>>, mut work: usize) {
        while work > 0 && self.phase != Phase::Rest {
            work = work.saturating_sub(self.advance(entities).max(1));
        }
    }

    /// Does the smallest piece of work. Returns how much it was.
    fn advance(&mut self, entities: &mut Herd<Entity<'a>>) -> usize {
        match self.phase {
            Phase::Rest => 0,
            Phase::Tidy { kind, piece } => {
                let (next, work) = self.tidy(entities, kind, piece);
                self.phase = match next {
                    Some((kind, piece)) => Phase::Tidy { kind, piece },
                    None => {
                        let known = self.known(entities);
                        self.tidy_at = self.pace.few.max(known + known / 2);
                        // Most objects are not in a circle and are gone already.
                        let enough = self.left + self.wait / if self.is_idle { 4 } else { 1 };
                        if known >= enough { Phase::Gather { kind: Kind::Entities, piece: 0 } } else { Phase::Rest }
                    }
                };
                work
            }
            Phase::Gather { kind, piece } => {
                let nodes: Vec<Node> = match kind {
                    Kind::Entities => entities.piece(piece).map(Node::Entity).collect(),
                    Kind::Closures => self.closures.piece(piece).map(Node::Func).collect(),
                    Kind::Buffers => self.buffers.piece(piece).map(Node::Buffer).collect(),
                };
                for node in &nodes {
                    self.spots.add(node);
                }
                self.phase = if piece + 1 < self.pieces(entities, kind) {
                    Phase::Gather { kind, piece: piece + 1 }
                } else if let Some(kind) = kind.next() {
                    Phase::Gather { kind, piece: 0 }
                } else {
                    self.work = 0;
                    self.kept = self.spots.len;
                    Phase::Count { again: false, at: 0, from: 0 }
                };
                nodes.len()
            }
            Phase::Count { again, at, from } => {
                if at >= self.spots.len {
                    self.phase = Phase::Judge { again, at: 0 };
                    return 1;
                }
                let spots = &mut self.spots;
                let (work, next) = follow(spots, at, from, again, |spots, node| {
                    let to = if again { spots.find_unused(&node) } else { spots.add(&node) };
                    if let Some(to) = to {
                        spots[to].inside = spots[to].inside.saturating_add(1);
                    }
                });
                if !again {
                    self.work += work;
                }
                self.phase = next.map_or(Phase::Count { again, at: at + 1, from: 0 }, |from| Phase::Count { again, at, from });
                work
            }
            Phase::Judge { again, at } => {
                if at >= self.spots.len {
                    self.phase = Phase::Spread { again, from: 0 };
                    return 1;
                }
                let spot = &mut self.spots[at];
                if !spot.used {
                    let count = spot.node.count();
                    // One that is gone needs no search either.
                    if count == 0 || count > spot.inside as usize {
                        spot.used = true;
                        self.waiting.push(at as u32);
                    }
                }
                spot.inside = 0;
                self.phase = Phase::Judge { again, at: at + 1 };
                1
            }
            Phase::Spread { again, from } => {
                let Some(&at) = self.waiting.last() else {
                    self.phase = if again { Phase::Group { at: 0, from: 0 } } else { Phase::Count { again: true, at: 0, from: 0 } };
                    return 1;
                };
                let mut found = Vec::new();
                let (work, next) = follow(&mut self.spots, at as usize, from, false, |spots, node| {
                    if let Some(to) = spots.find_unused(&node) {
                        spots[to].used = true;
                        found.push(to as u32);
                    }
                });
                if next.is_none() {
                    self.waiting.pop();
                    self.waiting.append(&mut found);
                } else {
                    // The one that is not finished has to stay last.
                    self.waiting.pop();
                    self.waiting.append(&mut found);
                    self.waiting.push(at);
                }
                self.phase = Phase::Spread { again, from: next.unwrap_or(0) };
                work
            }
            Phase::Group { at, from } => {
                if at >= self.spots.len {
                    self.phase = Phase::Check { at: 0 };
                    return 1;
                }
                let (work, next) = follow(&mut self.spots, at, from, true, |spots, node| {
                    if let Some(to) = spots.find_unused(&node) {
                        spots.join(at, to);
                    }
                });
                self.phase = next.map_or(Phase::Group { at: at + 1, from: 0 }, |from| Phase::Group { at, from });
                work
            }
            Phase::Check { at } => {
                if at >= self.spots.len {
                    self.phase = Phase::Drop;
                    return 1;
                }
                self.phase = Phase::Check { at: at + 1 };
                if self.spots[at].used { 1 } else { self.check_group(at) }
            }
            Phase::Drop => self.drop_some(),
            Phase::Finish { kind, piece } => {
                let (next, work) = self.tidy(entities, kind, piece);
                self.phase = match next {
                    Some((kind, piece)) => Phase::Finish { kind, piece },
                    None => {
                        // Those made since then count as new.
                        self.left = self.kept.min(self.known(entities));
                        self.wait = self.pace.few.max(self.left).max(self.work / 8);
                        self.tidy_at = self.left + self.wait;
                        Phase::Rest
                    }
                };
                work
            }
        }
    }

    fn tidy(&mut self, entities: &mut Herd<Entity<'a>>, kind: Kind, piece: usize) -> (Option<(Kind, usize)>, usize) {
        if piece >= self.pieces(entities, kind) {
            return (kind.next().map(|kind| (kind, 0)), 1);
        }
        let (next, work) = match kind {
            Kind::Entities => entities.tidy(piece),
            Kind::Closures => self.closures.tidy(piece),
            Kind::Buffers => self.buffers.tidy(piece),
        };
        (Some((kind, next)), work)
    }

    fn pieces(&self, entities: &Herd<Entity<'a>>, kind: Kind) -> usize {
        match kind {
            Kind::Entities => entities.pieces.len(),
            Kind::Closures => self.closures.pieces.len(),
            Kind::Buffers => self.buffers.pieces.len(),
        }
    }

    /// How many objects there are that a circle can go through, as far as is known.
    fn known(&self, entities: &Herd<Entity<'a>>) -> usize {
        entities.len + self.closures.len + self.buffers.len
    }

    /// Frees what is garbage in the group of this spot. The program cannot change anything meanwhile, so this is exact.
    fn check_group(&mut self, first: usize) -> usize {
        let spots = &mut self.spots;
        let mut group = Vec::new();
        let mut at = first;
        loop {
            // Whatever happens, this search is done with it.
            spots[at].used = true;
            if let Some(node) = spots[at].node.upgrade() {
                spots[at].checked = true;
                spots[at].inside = 0;
                group.push((at, node));
            }
            at = spots[at].ring as usize;
            if at == first {
                break;
            }
        }
        let mut work = group.len();
        let mut is_whole = true;
        for (_, node) in &group {
            let seen = node.each(0, usize::MAX, &mut |found| {
                if let Some(to) = spots.find(&found).filter(|&i| spots[i].checked) {
                    spots[to].inside = spots[to].inside.saturating_add(1);
                }
            });
            match seen {
                Some((seen, _)) => work += seen,
                None => is_whole = false,
            }
        }
        // The group itself holds one reference to each.
        let is_used = |spots: &Spots, (at, node): &(usize, Node)| !is_whole || node.count() > spots[*at].inside as usize + 1;
        let mut waiting: Vec<usize> = group.iter().filter(|one| is_used(spots, one)).map(|(at, _)| *at).collect();
        waiting.iter().for_each(|&at| spots[at].checked = false);
        while let Some(at) = waiting.pop() {
            let Some(node) = spots[at].node.upgrade() else { continue };
            node.each(0, usize::MAX, &mut |found| {
                if let Some(to) = spots.find(&found).filter(|&i| spots[i].checked) {
                    spots[to].checked = false;
                    waiting.push(to);
                }
            });
        }
        // What is still marked is garbage. Emptying what can change breaks every circle. Nothing is dropped here.
        for (at, node) in group {
            if !std::mem::take(&mut spots[at].checked) {
                continue;
            }
            match &node {
                Node::Entity(entity) => {
                    // The lists of all entities and stores may still lead here for a moment.
                    entity.removed.set(true);
                    self.kept = self.kept.saturating_sub(1);
                    self.held.push(entity.fields.take());
                    self.held.push(entity.tables.take().into_iter().map(Value::List).collect::<Vec<_>>().into());
                }
                Node::Slot(slot) => self.held.push(vec![slot.replace(Value::Void)].into()),
                Node::Buffer(buffer) => {
                    self.kept = self.kept.saturating_sub(1);
                    self.held.push(vec![Value::List(buffer.items.take())].into());
                }
                Node::Func(_) => self.kept = self.kept.saturating_sub(1),
                // These go together with what holds them.
                _ => continue,
            }
            self.empty.push(node);
        }
        work
    }

    fn drop_some(&mut self) -> usize {
        if let Some(last) = self.held.last_mut() {
            let Some(value) = last.pop() else {
                self.held.pop();
                return 1;
            };
            // Large values are taken apart, so that each step drops only a little.
            match value {
                Value::List(inner) | Value::Tuple(inner) | Value::Data(_, inner) | Value::Enum(_, _, inner) => self.held.extend(Rc::into_inner(inner)),
                Value::Entity(entity) => self.held.extend(Rc::into_inner(entity).map(|e| e.fields.take())),
                Value::Buffer(buffer) => self.held.extend(Rc::into_inner(buffer).map(|b| vec![Value::List(b.items.into_inner())].into())),
                Value::Map(map) | Value::Set(map) => return map.entries.len(),
                _ => {}
            }
            return 1;
        }
        if self.empty.pop().is_some() {
            return 1;
        }
        self.waiting = Vec::new();
        if let Some(last) = self.spots.places.pop() {
            return last.len() / 8;
        }
        if let Some(piece) = self.spots.pieces.pop() {
            return piece.len();
        }
        self.spots = Spots::default();
        self.phase = Phase::Finish { kind: Kind::Entities, piece: 0 };
        1
    }
}

/// Passes on references that the object at a spot holds. With `unused`, it skips objects that are in use.
/// Returns how much work it was, and where to go on if there is more.
fn follow<'a>(spots: &mut Spots<'a>, at: usize, from: usize, unused: bool, mut found: impl FnMut(&mut Spots<'a>, Node<'a>)) -> (usize, Option<usize>) {
    if unused && spots[at].used {
        return (1, None);
    }
    let Some(node) = spots[at].node.upgrade() else { return (1, None) };
    node.each(from, PIECE, &mut |node| found(spots, node)).unwrap_or((1, None))
}

impl<'a> Machine<'a, '_> {
    pub(super) fn track_entity(&mut self, entity: &Rc<Entity<'a>>) {
        self.entities.push(entity);
        self.pay_for_new();
    }

    pub(super) fn closure(&mut self, params: &'a [Name], body: &'a Body, used: Option<&'a Captures>, env: Env<'a>) -> Value<'a> {
        let func = Rc::new(Func::Closure { params, body, used, env });
        self.circles.closures.push(&func);
        self.pay_for_new();
        Value::Func(func)
    }

    pub(super) fn buffer(&mut self, items: Rc<Parts<'a>>) -> Value<'a> {
        let buffer = Rc::new(Buffer { items: RefCell::new(items) });
        self.circles.buffers.push(&buffer);
        self.pay_for_new();
        Value::Buffer(buffer)
    }

    /// Does a part of the search for each new object. So the search ends before there are many more.
    fn pay_for_new(&mut self) {
        let circles = &mut self.circles;
        if circles.phase == Phase::Rest {
            if circles.known(&self.entities) < circles.tidy_at {
                return;
            }
            circles.is_idle = false;
            circles.phase = Phase::Tidy { kind: Kind::Entities, piece: 0 };
        }
        circles.due += circles.pace.rate;
        if circles.due >= circles.pace.step {
            circles.due = 0;
            circles.step(&mut self.entities, circles.pace.step);
        }
    }

    /// Does a step while the program waits for its user. Returns whether there was anything to do.
    pub(super) fn search_while_idle(&mut self) -> bool {
        let circles = &mut self.circles;
        if circles.phase == Phase::Rest {
            if circles.known(&self.entities) < circles.left + circles.wait / 4 {
                return false;
            }
            circles.is_idle = true;
            circles.phase = Phase::Tidy { kind: Kind::Entities, piece: 0 };
        }
        circles.step(&mut self.entities, circles.pace.step);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::NoWindows;

    /// Searches all the time, and the program goes on after every bit of work.
    const TINY: Pace = Pace { few: 2, step: 1, rate: 1 };

    impl<'a> Machine<'a, '_> {
        /// How many entities and closures exist.
        fn alive(&self) -> usize {
            self.entities.iter().filter(|e| e.strong_count() > 0).count() + self.circles.closures.iter().filter(|f| f.strong_count() > 0).count() + self.circles.buffers.iter().filter(|b| b.strong_count() > 0).count()
        }
        fn finish_search(&mut self) {
            self.circles.step(&mut self.entities, usize::MAX);
        }
    }

    /// Runs a program. Returns what it printed, how many entities and closures are left at its end, and how many after
    /// one more search.
    fn left_at(pace: Pace, source: &str) -> (String, usize, usize) {
        let sources = Sources::from(source);
        let mut out = Vec::new();
        let result = crate::start(&sources, vec!["test".into()], &mut out, &mut NoWindows, |sources, machine| {
            machine.circles = Circles::with(pace);
            let problem = machine.entry(&sources.modules[0].file).err();
            let problem = problem.and_then(|stop| crate::testing::problem(machine, stop, "the program"));
            let before = machine.alive();
            machine.finish_search();
            machine.circles.phase = Phase::Gather { kind: Kind::Entities, piece: 0 };
            machine.finish_search();
            (problem, before, machine.alive())
        });
        let (problem, before, after) = result.unwrap_or_else(|r| panic!("did not run: {:?} {:?}\n{source}", r.errors, r.skipped));
        assert_eq!(problem, None, "{source}");
        (String::from_utf8(out).unwrap(), before, after)
    }

    fn left(source: &str) -> (String, usize, usize) {
        left_at(PACE, source)
    }

    const TEAM: &str = "entity Team(String name) {\n    Person? lead\n    Person[] all\n    Map<String, Person> by_name\n\
        action join(Person p) {\n        lead = p\n        all += [p]\n        by_name[p.name] = p\n    }\n}\n\
        entity Person(String name, Team team)\n\
        Team make(String name) {\n    Team! team = Team(name)\n    Person! p = Person(\"Ann\", team)\n\
        team.join(p) catch _e { }\n    return team\n}\n";

    #[test]
    fn circles_of_entities_are_freed() {
        let (_, before, after) = left(&format!("{TEAM}var i = 0\nwhile i < 20000 {{\n    i += 1\n    _ = make(\"a\")\n}}"));
        assert!(before < 5000, "{before} were left while running");
        assert_eq!(after, 0);
    }

    #[test]
    fn what_is_still_used_stays() {
        let source = format!(
            "{TEAM}Team! kept = make(\"kept\")\nPerson[] people\nvar i = 0\nwhile i < 5000 {{\n    i += 1\n    Team! t = make(\"t{{i}}\")\n\
             if i % 1000 == 0 {{ people += t.all }}\n}}\n\
             print(kept.lead?.team.name ?? \"lost\")\nfor p in people {{ print(\"{{p.team.name}} {{p.team.all.length}}\") }}"
        );
        for pace in [PACE, TINY] {
            let (out, ..) = left_at(pace, &source);
            assert_eq!(out, "kept\nt1000 1\nt2000 1\nt3000 1\nt4000 1\nt5000 1\n");
        }
    }

    #[test]
    fn circles_through_closures_are_freed() {
        // The closure captures the variable that holds it.
        let source = "Int count(Int n) {\n    () => Int f = () => n\n    f = () => { if n > 0 { return n }\n return f() }\n    return f()\n}\n\
                      var total = 0\nvar i = 0\nwhile i < 20000 {\n    i += 1\n    total += count(i)\n}\nprint(\"{total}\")";
        let (out, before, after) = left(source);
        assert_eq!(out, "200010000\n");
        assert!(before < 5000, "{before} were left while running");
        assert_eq!(after, 0);
    }

    #[test]
    fn circles_through_buffers_are_freed() {
        // The last one has neither an entity nor a closure in it.
        for (start, step) in [
            ("entity Page(Buffer<Page> links) {\n}", "Buffer<Page>! links = Buffer()\n    links.add(Page(links))"),
            ("data Node(Int n, Buffer<Node> kids)", "Buffer<Node>! kids = Buffer()\n    kids.add(Node(i, kids))"),
        ] {
            let source = format!("{start}\nvar i = 0\nwhile i < 20000 {{\n    i += 1\n    {step}\n}}\nprint(\"{{i}}\")");
            let (out, before, after) = left(&source);
            assert_eq!(out, "20000\n");
            assert!(before < 5000, "{before} were left while running");
            assert_eq!(after, 0);
        }
    }

    #[test]
    fn long_circles_do_not_overflow_the_stack() {
        let source = "entity Link(Link? next) {\n    Link? back\n    action close(Link other) { back = other }\n}\n\
                      void ring() {\n    Link! first = Link(none)\n    Link last = first\n\
                      var i = 0\n    while i < 300000 {\n        i += 1\n        last = Link(last)\n    }\n    first.close(last) catch _e { }\n}\nring()";
        assert_eq!(left(source).2, 0);
    }

    /// Links change all the time between the steps of a search. Objects also move from where it has not looked yet to
    /// where it has, so that it takes them for garbage. Whatever can be reached must keep its fields, or reading them
    /// crashes the interpreter.
    #[test]
    fn changes_during_a_search_free_nothing_in_use() {
        let source = "entity N(Int n) {\n    N? a\n    N[] all\n    Map<Int, N> named\n    (() => Int)? f\n\
            action link(N x) { a = x }\n    action add(N x) {\n        all += [x]\n        named[x.n % 3] = x\n    }\n\
            action clear() {\n        a = none\n        all = []\n        named = [:]\n        f = none\n    }\n\
            void keep(() => Int g) { f = g }\n}\n\
            Int walk(N start, Int steps) {\n    N at = start\n    var sum = 0\n    var i = 0\n    while i < steps {\n        i += 1\n\
                    sum += at.n + at.all.length\n        for x in at.all { sum += x.n }\n        N! next = at.a ?? return sum\n        at = next\n    }\n    return sum\n}\n\
            void move(N from, N to) {\n    N! x = from.a ?? return\n    to.link(x) catch _e { }\n    from.clear() catch _e { }\n}\n\
            N[] roots = [N(0), N(1), N(2), N(3), N(4), N(5), N(6), N(7)]\nvar seed = 12345\nvar total = 0\nvar i = 0\n\
            while i < 6000 {\n    i += 1\n    seed = (seed * 1103515245 + 12345) % 2147483648\n    Int! r = seed / 65536\n\
                N! x = roots[r % 8]\n    N! y = roots[r / 8 % 8]\n    N! z = N(i)\n    Int! what = r / 64 % 9\n\
                if what == 0 { roots[r % 8] = z }\n    if what <= 2 {\n        z.link(y) catch _e { }\n        x.link(z) catch _e { }\n    }\n\
                if what == 3 { x.add(y) catch _e { } }\n    if what == 4 { x.clear() catch _e { } }\n\
                if what == 5 { x.keep(() => y.n) }\n    if what > 5 { move(x, y) }\n    if x.all.length > 20 { x.clear() catch _e { } }\n\
                total += walk(x, 10)\n}\nroots = []\nprint(\"{total > 0}\")";
        let mut paces = vec![PACE];
        for step in [1, 7, 50, 1000] {
            for rate in [1, 9, 60] {
                paces.push(Pace { few: 2, step, rate });
            }
        }
        for pace in paces {
            let (out, _, after) = left_at(pace, source);
            assert_eq!((out.as_str(), after), ("true\n", 0));
        }
    }

    /// Pauses a search at every two points, and at each moves the only link to an object to another place. The second
    /// count makes up for one such move, but not for two at the right moments. Then only the last check saves the object.
    #[test]
    fn objects_can_move_at_any_time() {
        for first in 0..60 {
            for second in 0..30 {
                // The fifth entity starts the search, and each new one lets it do the smallest piece of work.
                let source = format!(
                    "entity N(Int n) {{\n    N? next\n    action link(N? x) {{ next = x }}\n}}\n\
                     void prepare(N x) {{\n    N! one = N(3)\n    one.link(N(4)) catch _e {{ }}\n    x.link(one) catch _e {{ }}\n}}\n\
                     void move(N x, N y) {{\n    y.link(x.next) catch _e {{ }}\n    x.link(none) catch _e {{ }}\n}}\n\
                     void wait(Int times) {{\n    var i = 0\n    while i < times {{\n        i += 1\n        _ = N(6)\n    }}\n}}\n\
                     N! a = N(1)\nN! b = N(2)\nprepare(a)\nN! last = N(5)\nwait({first})\nmove(a, b)\nwait({second})\n\
                     N? one = b.next\nif one != none {{ move(one, last) }}\none = none\nwait(200)\n\
                     print(\"{{b.next?.n ?? 0}} {{last.next?.n ?? 0}}\")"
                );
                assert_eq!(left_at(Pace { few: 5, step: 1, rate: 1 }, &source).0, "3 4\n", "{first} {second}");
            }
        }
    }

    /// Each step must stay small, however many objects there are.
    #[test]
    fn steps_are_small() {
        let source = format!("{TEAM}Team[] teams\nvar i = 0\nwhile i < 20000 {{\n    i += 1\n    teams += [make(\"a\")]\n}}\nprint(\"{{teams.length}}\")\nteams = []");
        let sources = Sources::from(source.as_str());
        let result = crate::start(&sources, vec!["test".into()], &mut Vec::new(), &mut NoWindows, |sources, machine| {
            assert!(machine.entry(&sources.modules[0].file).is_ok());
            machine.finish_search();
            machine.circles.phase = Phase::Gather { kind: Kind::Entities, piece: 0 };
            let (mut total, mut most) = (0, 0);
            while machine.circles.phase != Phase::Rest {
                let work = machine.circles.advance(&mut machine.entities);
                total += work;
                most = most.max(work);
            }
            (machine.alive(), total, most)
        });
        let (alive, total, most) = result.unwrap_or_else(|r| panic!("did not run: {:?} {:?}", r.errors, r.skipped));
        assert_eq!(alive, 0);
        assert!(total > 100_000 && most <= SPOTS, "{total} in all, and {most} at once");
    }
}
