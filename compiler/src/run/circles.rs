//! Frees objects that refer to each other in a circle, which counting references alone never frees.
//!
//! Every circle goes through a field of an entity or a variable that a closure captured, because all other values are
//! immutable. So it is enough to start from entities and closures. For each object found from there, this counts the
//! references that come from the others. An object with more references than that is used from outside, by a variable
//! for example, and so is everything it leads to. The rest can never be reached again.
//!
//! A reference that this code does not know about only keeps an object alive.

use super::*;

/// How many new objects are worth a search.
const FEW: usize = 1024;

pub(super) struct Circles<'a> {
    closures: Vec<Weak<Func<'a>>>,
    /// Forgets objects that no longer exist once this many are known.
    tidy_at: usize,
    /// How many objects were left after the last search.
    left: usize,
    /// How many new ones there must be before the next. It grows with the work of a search, to keep the total in proportion.
    wait: usize,
}

impl Circles<'_> {
    pub fn new() -> Self {
        Circles { closures: Vec::new(), tidy_at: FEW, left: 0, wait: FEW }
    }
}

/// An object that can hold others.
enum Node<'a> {
    Entity(Rc<Entity<'a>>),
    Func(Rc<Func<'a>>),
    Slot(Slot<'a>),
    Parts(Rc<Parts<'a>>),
    Map(Rc<Table<'a>>),
    Entry(Rc<(Value<'a>, Value<'a>)>),
    Distinct(Rc<Value<'a>>),
    Task(Rc<Started<'a>>),
}

impl<'a> Node<'a> {
    fn of(value: &Value<'a>) -> Option<Self> {
        Some(match value {
            Value::Entity(entity) => Node::Entity(entity.clone()),
            Value::Func(func) => Node::Func(func.clone()),
            Value::List(parts) | Value::Tuple(parts) | Value::Data(_, parts) | Value::Enum(_, _, parts) => Node::Parts(parts.clone()),
            Value::Map(map) => Node::Map(map.clone()),
            Value::Entry(entry) => Node::Entry(entry.clone()),
            Value::Distinct(_, inner) => Node::Distinct(inner.clone()),
            Value::Task(started) => Node::Task(started.clone()),
            // Listed in full, so that a new kind of value is not forgotten here.
            Value::Void | Value::None | Value::Bool(_) | Value::Int(_) | Value::Sized(..) | Value::Float(_) | Value::Money(_) => return None,
            Value::Date(_) | Value::Str(_) | Value::Bytes(_) | Value::Char(_) | Value::Id(..) | Value::Pointer(_) => return None,
            // Threads share only copies, so these never lead back to an object of this one.
            Value::Scope(_) | Value::Sender(_) | Value::Receiver(_) => return None,
        })
    }

    /// Its address, and how many references to it there are.
    fn place(&self) -> (usize, usize) {
        fn of<T>(rc: &Rc<T>) -> (usize, usize) {
            (Rc::as_ptr(rc) as usize, Rc::strong_count(rc))
        }
        match self {
            Node::Entity(rc) => of(rc),
            Node::Func(rc) => of(rc),
            Node::Slot(rc) => of(rc),
            Node::Parts(rc) => of(rc),
            Node::Map(rc) => of(rc),
            Node::Entry(rc) => of(rc),
            Node::Distinct(rc) => of(rc),
            Node::Task(rc) => of(rc),
        }
    }

    /// Passes on every reference it holds, and returns how many values it looked at. Gives none if one is being changed.
    fn each(&self, found: &mut impl FnMut(Node<'a>)) -> Option<usize> {
        let mut seen = 0;
        let mut look = |value: &Value<'a>| {
            seen += 1;
            if let Some(node) = Node::of(value) {
                found(node);
            }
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
            Node::Parts(parts) => parts.iter().for_each(look),
            Node::Map(map) => map.held().for_each(look),
            Node::Entry(entry) => [&entry.0, &entry.1].into_iter().for_each(look),
            Node::Distinct(inner) => look(inner),
            // The result or error of a task on this thread.
            Node::Task(started) => started.kept.try_borrow().ok()?.iter().for_each(|kept| look(kept.as_ref().unwrap_or_else(|e| e))),
        }
        Some(seen)
    }
}

#[derive(Default)]
struct Graph<'a> {
    nodes: Vec<Node<'a>>,
    /// For each node, how many references to it come from the others.
    inside: Vec<usize>,
    places: HashMap<usize, usize>,
}

impl<'a> Graph<'a> {
    fn add(&mut self, node: Node<'a>) -> usize {
        *self.places.entry(node.place().0).or_insert_with(|| {
            self.nodes.push(node);
            self.inside.push(0);
            self.nodes.len() - 1
        })
    }

    /// Finds everything that the first nodes lead to. Returns how much there was to look at.
    fn explore(&mut self) -> Option<usize> {
        let (mut next, mut work) = (0, 0);
        let mut found = Vec::new();
        while next < self.nodes.len() {
            work += 1 + self.nodes[next].each(&mut |node| found.push(node))?;
            for node in found.drain(..) {
                let i = self.add(node);
                self.inside[i] += 1;
            }
            next += 1;
        }
        Some(work)
    }

    /// Whether each node is used from outside, directly or through others.
    fn used(&self) -> Option<Vec<bool>> {
        // The graph itself holds one reference to each.
        let mut used: Vec<bool> = self.nodes.iter().zip(&self.inside).map(|(n, inside)| n.place().1 > inside + 1).collect();
        let mut waiting: Vec<usize> = (0..used.len()).filter(|&i| used[i]).collect();
        while let Some(i) = waiting.pop() {
            self.nodes[i].each(&mut |node| {
                let to = self.places[&node.place().0];
                if !std::mem::replace(&mut used[to], true) {
                    waiting.push(to);
                }
            })?;
        }
        Some(used)
    }
}

impl<'a> Machine<'a, '_> {
    pub(super) fn track_entity(&mut self, entity: &Rc<Entity<'a>>) {
        self.make_room();
        self.entities.push(Rc::downgrade(entity));
    }

    pub(super) fn closure(&mut self, params: &'a [Name], body: &'a Body, env: Env<'a>) -> Value<'a> {
        let func = Rc::new(Func::Closure { params, body, env });
        self.make_room();
        self.circles.closures.push(Rc::downgrade(&func));
        Value::Func(func)
    }

    /// Before another object is added: forgets those that are gone, and looks for circles if there are many new ones.
    fn make_room(&mut self) {
        if self.entities.len() + self.circles.closures.len() >= self.circles.tidy_at {
            self.free_circles(1);
        }
    }

    /// Called when the program is about to wait for its user, so that a search is less likely to be needed at a busy time.
    pub(super) fn free_circles_while_idle(&mut self) {
        self.free_circles(4);
    }

    /// Looks for circles if there are enough new objects. A larger `haste` makes do with fewer.
    fn free_circles(&mut self, haste: usize) {
        if self.entities.len() + self.circles.closures.len() >= self.circles.left + self.circles.wait / haste {
            let alive = self.forget_gone();
            // Most objects are not in a circle and are gone already.
            if alive >= self.circles.left + self.circles.wait / haste {
                self.search_circles();
            }
        }
    }

    fn forget_gone(&mut self) -> usize {
        self.entities.retain(|e| e.strong_count() > 0);
        self.circles.closures.retain(|f| f.strong_count() > 0);
        let alive = self.entities.len() + self.circles.closures.len();
        self.circles.tidy_at = FEW.max(alive * 2);
        alive
    }

    fn search_circles(&mut self) {
        let mut graph = Graph::default();
        for entity in self.entities.iter().filter_map(Weak::upgrade) {
            graph.add(Node::Entity(entity));
        }
        for func in self.circles.closures.iter().filter_map(Weak::upgrade) {
            graph.add(Node::Func(func));
        }
        // Without an answer, something is being changed right now. A later search will do.
        let Some(work) = graph.explore() else { return };
        let Some(used) = graph.used() else { return };

        // Empties what can change, which breaks every circle. The graph still holds each object, so nothing is freed
        // before all of them are empty, and long chains are not freed by recursion.
        for (node, _) in graph.nodes.iter().zip(used).filter(|(_, used)| !used) {
            match node {
                Node::Entity(entity) => {
                    entity.fields.take();
                    entity.tables.take();
                }
                Node::Slot(slot) => drop(slot.replace(Value::Void)),
                _ => {}
            }
        }
        drop(graph);
        self.circles.left = self.forget_gone();
        self.circles.wait = FEW.max(self.circles.left).max(work / 8);
    }
}

#[cfg(test)]
mod tests {
    use crate::Sources;
    use crate::ui::NoWindows;

    /// Runs a program. Returns what it printed, how many entities and closures are left at its end, and how many after
    /// one more search.
    fn left(source: &str) -> (String, usize, usize) {
        let sources = Sources::from(source);
        let mut out = Vec::new();
        let result = crate::start(&sources, vec!["test".into()], &mut out, &mut NoWindows, |sources, machine| {
            let problem = machine.entry(&sources.modules[0].file).err();
            let problem = problem.and_then(|stop| crate::testing::problem(machine, stop, "the program"));
            let before = machine.forget_gone();
            machine.search_circles();
            (problem, before, machine.circles.left)
        });
        let (problem, before, after) = result.unwrap_or_else(|r| panic!("did not run: {:?} {:?}\n{source}", r.errors, r.skipped));
        assert_eq!(problem, None, "{source}");
        (String::from_utf8(out).unwrap(), before, after)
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
        let (out, ..) = left(&source);
        assert_eq!(out, "kept\nt1000 1\nt2000 1\nt3000 1\nt4000 1\nt5000 1\n");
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
    fn long_circles_do_not_overflow_the_stack() {
        let source = "entity Link(Link? next) {\n    Link? back\n    action close(Link other) { back = other }\n}\n\
                      void ring() {\n    Link! first = Link(none)\n    Link last = first\n\
                      var i = 0\n    while i < 300000 {\n        i += 1\n        last = Link(last)\n    }\n    first.close(last) catch _e { }\n}\nring()";
        assert_eq!(left(source).2, 0);
    }
}
