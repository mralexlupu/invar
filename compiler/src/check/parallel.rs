//! Scopes and the tasks they start. A parallel task gets copies, so only values that nobody can change may cross.

use super::*;

/// A closure that is being checked.
pub(super) struct Border {
    /// Whether it runs as a parallel task.
    is_task: bool,
    /// Names before this place in the list belong to the code around it.
    size: usize,
    /// The names from there that it uses, and where it first does.
    names: Vec<(String, Span)>,
    this: Option<Span>,
    /// A variable from there that it changes.
    changes: Option<String>,
}

/// Whether a function can go to a parallel task.
#[derive(Clone)]
pub(super) struct Carried {
    /// Why not, if so.
    problem: Option<String>,
    /// The names that go with it. They must never change.
    locals: Vec<usize>,
}

const ANY_FUNCTION: &str = "a function may use anything unless its type is marked `sendable`";

const COPY: &str = "copy what the task needs, such as fields or an `id`, into constants first";

impl Checker<'_> {
    /// `Bytes`, `Atomic`, `Task<T>`, `Sender<T>`, `Receiver<T>` or `Mutex<T>`
    pub(super) fn parallel_type(&mut self, name: &str, args: &[Type], span: Span) -> Ty {
        match (name, args) {
            ("Bytes", []) => Ty::Bytes,
            ("Atomic", []) => Ty::Atomic,
            ("Mutex", [item]) => {
                let ty = self.element(item, "a `Mutex`");
                if !matches!(ty, Ty::Param(_)) {
                    self.must_be_sendable(&ty, "this cannot be in a `Mutex`", item.span);
                }
                Ty::Mutex(Box::new(ty))
            }
            ("Task", []) => Ty::Task(Box::new(Ty::Void), Vec::new()),
            ("Task", [result]) => Ty::Task(Box::new(self.resolve(result)), Vec::new()),
            ("Sender" | "Receiver", [item]) => {
                let ty = self.element(item, "a channel");
                // Nobody can make a channel for a type parameter, so there it does no harm.
                if !matches!(ty, Ty::Param(_)) {
                    self.must_be_sendable(&ty, "this cannot go through a channel", item.span);
                }
                if name == "Sender" { Ty::Sender(Box::new(ty)) } else { Ty::Receiver(Box::new(ty)) }
            }
            ("Sender" | "Receiver" | "Mutex", _) => {
                self.error_help(span, format!("`{name}` needs the type of its values"), format!("write something like `{name}<Int>`"));
                Ty::Unknown
            }
            _ => {
                self.error(span, format!("`{name}` does not take these types in `< >`"));
                Ty::Unknown
            }
        }
    }

    /// `Mutex(value)` or `Atomic(0)`
    pub(super) fn make_shared(&mut self, name: &str, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        let is_mutex = name == "Mutex";
        let item = if is_mutex { Ty::Param("T".into()) } else { Ty::Int };
        let mut known = Known::new();
        if let Some(Ty::Mutex(item)) = expected.map(Ty::present)
            && types.is_empty()
        {
            known.insert("T".into(), (**item).clone());
        }
        let signature = Signature {
            name: name.into(),
            generics: if is_mutex { vec![("T".into(), vec![Bound::Sendable])] } else { Vec::new() },
            params: vec![ParamInfo { name: "value".into(), ty: item.clone(), has_default: false }],
            result: if is_mutex { Ty::Mutex(Box::new(item)) } else { Ty::Atomic },
            fails: Vec::new(),
            passes_errors: false,
        };
        self.call(signature, known, types, args, span, None)
    }

    /// Why a value of this type cannot go to another task, if it cannot.
    pub(super) fn unsendable(&self, ty: &Ty, open: &mut Vec<Ty>) -> Option<String> {
        let mut named = Vec::new();
        let mut problem = None;
        ty.any_held(&mut |t| {
            match t {
                Ty::Named(_) | Ty::Generic(..) => named.push(t.clone()),
                Ty::Func { sendable, .. } if !sendable => problem = Some(ANY_FUNCTION.to_string()),
                Ty::Param(name) if !self.satisfies(t, &Bound::Sendable) => problem = Some(format!("`{name}` can be any type unless it is marked `{name}: Sendable`")),
                Ty::Buffer(_) => problem = Some("a `Buffer` can change; `freeze` it and send the list".into()),
                Ty::File => problem = Some("a `File` belongs to the task that opened it; open it in the other task".into()),
                Ty::Pointer => problem = Some("only C knows what a `Pointer` leads to".into()),
                Ty::Pipeline(..) => problem = Some("a pipeline runs in the task that made it".into()),
                Ty::Task(..) | Ty::Scope => problem = Some("a task belongs to the scope that started it".into()),
                _ => {}
            }
            problem.is_some()
        });
        problem.or_else(|| {
            named.into_iter().find_map(|ty| {
                if open.contains(&ty) || open.len() > MAX_INSIDE {
                    return None;
                }
                let info = &self.types[ty.id()?];
                match &info.kind {
                    TypeKindInfo::Trait(_) => return Some(format!("`{}` can be any type", info.name)),
                    TypeKindInfo::Entity(entity) => {
                        let what = if entity.is_store { "a store" } else { "an entity" };
                        return Some(format!("`{}` is {what}, which belongs to the task that made it", info.name));
                    }
                    _ => {}
                }
                let parts = self.held(&ty);
                open.push(ty);
                parts.iter().find_map(|t| self.unsendable(t, open))
            })
        })
    }

    fn must_be_sendable(&mut self, ty: &Ty, message: &str, span: Span) {
        if let Some(why) = self.unsendable(ty, &mut Vec::new()) {
            self.error_help(span, format!("{message}, because {why}"), COPY);
        }
    }

    /// Checks what goes through a channel that is made here.
    pub(super) fn check_channel(&mut self, made: &Ty, span: Span) {
        if let Ty::Tuple(parts) = made
            && let [Ty::Sender(item), Ty::Receiver(_)] = &parts[..]
        {
            self.must_be_sendable(item, "this cannot go through a channel", span);
        }
        if let Ty::Shared(SharedKind::Broadcast, parts) = made {
            self.must_be_sendable(&parts[0], "this cannot be sent to other tasks", span);
        }
    }

    /// `Limit`, `Broadcast<T>` or `SharedMap<K, V>`
    pub(super) fn shared_type(&mut self, kind: SharedKind, args: &[Type], span: Span) -> Ty {
        let (count, example) = match kind {
            SharedKind::Limit => (0, "Limit"),
            SharedKind::Broadcast => (1, "Broadcast<Int>"),
            SharedKind::SharedMap => (2, "SharedMap<String, Int>"),
        };
        if args.len() != count {
            self.error_help(span, format!("`{}` takes {}", kind.name(), super::count(count, "type")), format!("write something like `{example}`"));
            return Ty::Unknown;
        }
        let mut types = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let ty = self.element(arg, &format!("a `{}`", kind.name()));
            // Nobody can make one for a type parameter that may be anything, so there it does no harm.
            if !matches!(ty, Ty::Param(_)) {
                self.must_be_sendable(&ty, &format!("this cannot be in a `{}`", kind.name()), arg.span);
            }
            if i == 0 && kind == SharedKind::SharedMap && !self.satisfies(&ty, &Bound::Hash) {
                let message = format!("`{}` cannot be the key of a map", self.show(&ty));
                self.error(arg.span, message);
            }
            types.push(ty);
        }
        Ty::Shared(kind, types)
    }

    /// `HashMap<K, V>`, `Deque<T>` and so on.
    pub(super) fn collection_type(&mut self, kind: Coll, args: &[Type], span: Span) -> Ty {
        let wanted = if kind.is_map() { 2 } else { 1 };
        if args.len() != wanted {
            let example = if kind.is_map() { "<String, Int>" } else { "<Int>" };
            self.error_help(span, format!("`{}` takes {}", kind.name(), count(wanted, "type")), format!("write something like `{}{example}`", kind.name()));
            return Ty::Unknown;
        }
        let types: Vec<Ty> = args.iter().map(|arg| self.element(arg, &format!("a `{}`", kind.name()))).collect();
        // The library's own functions say nothing about what T can do.
        if !self.in_library {
            for bound in Self::collection_bounds(kind) {
                if !self.satisfies(&types[0], &bound) {
                    let what = if bound == Bound::Ord { "has no order" } else { "cannot be a key" };
                    self.error(args[0].span, format!("`{}` needs `{}`, but `{}` {what}", kind.name(), self.show_bound(&bound), self.show(&types[0])));
                }
            }
        }
        Ty::Coll(kind, types)
    }

    fn collection_bounds(kind: Coll) -> Vec<Bound> {
        if kind.has_order() { vec![Bound::Ord] } else if kind.is_hashed() { vec![Bound::Hash] } else { Vec::new() }
    }

    /// `HashMap(map)`, `SortedSet(list)` or `Deque<Int>()`
    pub(super) fn make_collection(&mut self, kind: Coll, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        let names: &[&str] = if kind.is_map() { &["K", "V"] } else { &["T"] };
        let params: Vec<Ty> = names.iter().map(|n| Ty::Param(n.to_string())).collect();
        let from = if kind.is_map() { Ty::Map(Box::new(params[0].clone()), Box::new(params[1].clone())) } else { Ty::List(Box::new(params[0].clone())) };
        let bounds = |i: usize| if i == 0 { Self::collection_bounds(kind) } else { Vec::new() };
        let signature = Signature {
            name: kind.name().into(),
            generics: names.iter().enumerate().map(|(i, n)| (n.to_string(), bounds(i))).collect(),
            params: if args.is_empty() { Vec::new() } else { vec![ParamInfo { name: "items".into(), ty: from, has_default: false }] },
            result: Ty::Coll(kind, params),
            fails: Vec::new(),
            passes_errors: false,
        };
        let mut known = Known::new();
        if let Some(Ty::Coll(wanted, given)) = expected.map(Ty::present)
            && *wanted == kind
            && types.is_empty()
            && !given.iter().any(|ty| ty.is_unknown() || is_open(ty))
        {
            known.extend(names.iter().map(|n| n.to_string()).zip(given.iter().cloned()));
        }
        self.call(signature, known, types, args, span, expected)
    }

    /// `Limit(4)` or `SharedMap<String, Int>()`
    pub(super) fn make_shared_kind(&mut self, kind: SharedKind, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        let is_limit = kind == SharedKind::Limit;
        let param = |name: &str| Ty::Param(name.into());
        let signature = Signature {
            name: kind.name().into(),
            generics: if is_limit { Vec::new() } else { vec![("K".into(), vec![Bound::Hash, Bound::Sendable]), ("V".into(), vec![Bound::Sendable])] },
            params: if is_limit { vec![ParamInfo { name: "at_once".into(), ty: Ty::Int, has_default: false }] } else { Vec::new() },
            result: Ty::Shared(kind, if is_limit { Vec::new() } else { vec![param("K"), param("V")] }),
            fails: Vec::new(),
            passes_errors: false,
        };
        self.call(signature, Known::new(), types, args, span, expected)
    }

    pub(super) fn scope(&mut self, name: &Name, body: &Block) {
        self.scoped(|c| {
            c.declare(name, Ty::Scope, Kind::Constant);
            c.body.locals.last_mut().unwrap().used = true;
            c.body.scopes.push((name.text.clone(), Vec::new()));
            c.block(body);
            let (_, fails) = c.body.scopes.pop().expect("added above");
            c.leave_with(fails, name.span);
        });
    }

    /// `s.spawn(...)`, where `s` is the scope at this place in the list of names.
    pub(super) fn scope_call(&mut self, scope: usize, name: &Name, args: &[Arg], span: Span) -> Ty {
        let scope_name = self.body.locals[scope].name.clone();
        self.uses_local(scope, span);
        self.body.locals[scope].used = true;
        if name.text == "start" {
            self.impure(span, "starts a task".into());
            let ty = self.started_task(args, &format!("write a function here, as in `{scope_name}.start(load)`"), span);
            if let Ty::Task(_, fails) = &ty {
                self.scope_fails(&scope_name, fails, span);
            }
            return ty;
        }
        if name.text == "actor" {
            self.impure(span, "starts an actor".into());
            return self.actor_call(&scope_name, args, span);
        }
        if name.text != "spawn" {
            self.quiet_args(args);
            self.raise(&[Ty::Unknown], span);
            self.error_help(name.span, format!("a scope has no `{}`", name.text), format!("write `{scope_name}.spawn(() => ...)`"));
            return Ty::Unknown;
        }
        self.impure(span, "starts a parallel task".into());
        let form = format!("write a closure here, as in `{scope_name}.spawn(() => work())`");
        let [Arg { label: None, value }] = args else {
            self.quiet_args(args);
            self.error_help(span, "`spawn` takes one closure without parameters", form);
            return Ty::Unknown;
        };
        let ty = match &value.kind {
            ExprKind::Closure { params, body, .. } if params.is_empty() => self.task_closure(body, value.span),
            ExprKind::Name(function) if self.local(function).is_none() && self.names.functions.contains_key(function) => {
                let ty = self.separate(|c| c.expr(value, None));
                if self.functions[self.names.functions[function]].foreign.is_some() {
                    self.error_help(value.span, format!("`{function}` is foreign code"), "write a closure that calls it inside `unsafe`");
                    return Ty::Unknown;
                }
                ty
            }
            _ => {
                let count = self.errors.len();
                let ty = self.separate(|c| c.expr(value, Some(&Ty::Unknown)));
                if matches!(ty, Ty::Func { .. }) {
                    return self.spawned_value(value, ty, &scope_name, &form);
                }
                if ty == Ty::Unknown && self.errors.len() > count {
                    return Ty::Unknown;
                }
                self.error_help(value.span, "`spawn` takes one closure without parameters", form);
                return Ty::Unknown;
            }
        };
        self.spawned(ty, value.span, &scope_name, &form)
    }

    /// `s.spawn(work)`, where `work` holds a function.
    fn spawned_value(&mut self, value: &Expr, ty: Ty, scope_name: &str, form: &str) -> Ty {
        let wanted = Ty::Func { sendable: true, params: Vec::new(), result: Box::new(Ty::Void), fails: Vec::new() };
        let ty = self.as_sendable(value, ty, Some(&wanted));
        if let Ty::Func { sendable: false, .. } = ty {
            let why = self.stuck.get(&value.span).cloned().unwrap_or_else(|| ANY_FUNCTION.into());
            self.error(value.span, format!("this function cannot go to a parallel task, because {why}"));
            return Ty::Unknown;
        }
        self.spawned(ty, value.span, scope_name, form)
    }

    /// The type of a closure without parameters that runs as a parallel task.
    fn task_closure(&mut self, body: &Body_, span: Span) -> Ty {
        self.open_border(true);
        let ty = self.separate(|c| c.closure(&[], &[], body, None, span));
        let border = self.body.borders.pop().expect("added above");
        self.close_border(border, span);
        ty
    }

    /// `Actor<Stock>`
    pub(super) fn actor_type(&mut self, args: &[Type], span: Span) -> Ty {
        let ty = if let [entity] = args { self.resolve(entity) } else { Ty::Void };
        if ty == Ty::Unknown || self.entity_of(&ty).is_some() {
            return Ty::Actor(Box::new(ty));
        }
        self.error_help(span, "`Actor` needs an entity", "write something like `Actor<Stock>`");
        Ty::Unknown
    }

    /// `s.actor(() => Stock())`
    fn actor_call(&mut self, scope_name: &str, args: &[Arg], span: Span) -> Ty {
        let form = format!("write a closure that makes an entity, as in `{scope_name}.actor(() => Stock())`");
        let (value, rest) = match args {
            [Arg { label: None, value }, rest @ ..] => (value, rest),
            _ => {
                self.quiet_args(args);
                self.error_help(span, "`actor` takes a closure without parameters", form);
                return Ty::Unknown;
            }
        };
        match rest {
            [] => {}
            [Arg { label: Some(label), value }] if label.text == "waiting" => self.check(value, &Ty::Int),
            _ => {
                self.quiet_args(rest);
                self.error_help(span, "`actor` takes a closure and `waiting`", form.clone());
            }
        }
        let ty = match &value.kind {
            ExprKind::Closure { params, body, .. } if params.is_empty() => self.task_closure(body, value.span),
            _ => {
                self.quiet_args(&args[..1]);
                self.error_help(value.span, "`actor` takes a closure without parameters", form);
                return Ty::Unknown;
            }
        };
        let Ty::Func { result, fails, .. } = ty else { return Ty::Unknown };
        for fail in &fails {
            self.must_be_sendable(fail, "an error of this task cannot leave it", value.span);
        }
        self.scope_fails(scope_name, &fails, value.span);
        if *result == Ty::Unknown || self.entity_of(&result).is_some() {
            return Ty::Actor(result);
        }
        let message = format!("an actor owns an entity, and this gives `{}`", self.show(&result));
        self.error_help(value.span, message, form);
        Ty::Unknown
    }

    /// `actor.tell(...)`
    pub(super) fn tell_call(&mut self, function: &'static Function, known: Known, args: &[Arg], span: Span) -> Ty {
        let signature = self.bare_signature(function, true);
        let (ty, sink) = self.collect(|c| c.call(signature, known, &[], args, span, None));
        if !sink.fails.is_empty() {
            let message = format!("this can fail with `{}`, and nobody would know", self.show_all(&sink.fails));
            self.error_help(span, message, "handle it inside with `catch`, or use `ask`");
        }
        ty
    }

    /// `race([...])` and `first_success([...])`. The functions in the list can have different errors.
    pub(super) fn race_call(&mut self, name: &str, args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        self.impure(span, format!("uses `{name}`"));
        let form = format!("write something like `{name}([() => load(near), () => load(far)])`");
        let [Arg { label: None, value }] = args else {
            self.quiet_args(args);
            self.error_help(span, format!("`{name}` takes a list of functions"), form);
            return Ty::Unknown;
        };
        let works: Vec<&Expr> = if let ExprKind::List(items) = &value.kind { items.iter().collect() } else { Vec::new() };
        if works.is_empty() {
            let ty = self.separate(|c| c.expr(value, None));
            return match ty {
                Ty::Unknown => Ty::Unknown,
                Ty::List(work) => match *work {
                    Ty::Func { sendable: true, params, result, fails } if params.is_empty() => {
                        self.must_be_sendable(&result, "the result of this work cannot leave its task", span);
                        self.raise(&fails, span);
                        *result
                    }
                    other => {
                        let message = format!("`{name}` needs a list of `sendable` functions without parameters, and these are `{}`", self.show(&other));
                        self.error_help(value.span, message, form);
                        Ty::Unknown
                    }
                },
                other => {
                    let message = format!("`{name}` takes a list of functions, and this is `{}`", self.show(&other));
                    self.error_help(value.span, message, form);
                    Ty::Unknown
                }
            };
        }
        let result = expected.filter(|e| !is_open(e) && **e != Ty::Void).cloned().unwrap_or_else(|| Ty::Param("?result".into()));
        let wanted = Ty::Func { sendable: true, params: Vec::new(), result: Box::new(result), fails: Vec::new() };
        let (mut all, mut errors) = (Ty::Never, Vec::new());
        for work in works {
            let ty = self.separate(|c| c.expr(work, Some(&wanted)));
            let Ty::Func { sendable, params, result, fails } = ty else {
                if ty != Ty::Unknown {
                    self.error_help(work.span, format!("this is `{}`, not a function", self.show(&ty)), "put `() =>` before it");
                }
                all = Ty::Unknown;
                continue;
            };
            if !params.is_empty() {
                self.error_help(work.span, "this function takes values, and it gets none", form.clone());
                all = Ty::Unknown;
                continue;
            }
            if !sendable {
                let why = self.stuck.get(&work.span).cloned().unwrap_or_else(|| ANY_FUNCTION.into());
                self.error(work.span, format!("this function cannot go to a parallel task, because {why}"));
            }
            self.must_be_sendable(&result, "the result of this work cannot leave its task", work.span);
            for fail in fails {
                self.must_be_sendable(&fail, "an error of this work cannot leave its task", work.span);
                if !errors.contains(&fail) {
                    errors.push(fail);
                }
            }
            match self.join(&all, &result) {
                Some(joined) => all = joined,
                None => {
                    let message = format!("this gives `{}`, but the ones before give `{}`", self.show(&result), self.show(&all));
                    self.error(work.span, message);
                }
            }
        }
        self.raise(&errors, span);
        all
    }

    /// Adds a stage to a pipeline, or starts one, or does the same work on every element of a list.
    pub(super) fn pipeline_call(&mut self, function: &'static Function, known: Known, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        if has_attribute(function, "parallel")
            && let Some(item) = known.get("T").cloned()
        {
            self.must_be_sendable(&item, &format!("`{}` cannot give these to parallel tasks", function.name.text), span);
        }
        let signature = self.bare_signature(function, true);
        let (ty, sink) = self.collect(|c| c.call(signature, known, types, args, span, expected));
        for fail in &sink.fails {
            self.must_be_sendable(fail, "an error of this work cannot leave its task", span);
        }
        match ty {
            Ty::Pipeline(item, _) | Ty::List(item) if *item == Ty::Void => {
                self.raise(&sink.fails, span);
                self.error_help(span, "this work gives no value, so nothing would come out", "give a value, or end the pipeline with `.each(...)`");
                Ty::Unknown
            }
            Ty::Pipeline(item, mut fails) => {
                // Nothing runs yet, so the errors come later.
                sink.fails.iter().for_each(|f| if !fails.contains(f) { fails.push(f.clone()) });
                Ty::Pipeline(item, fails)
            }
            ty => {
                self.raise(&sink.fails, span);
                if sink.unknown {
                    self.raise(&[Ty::Unknown], span);
                }
                ty
            }
        }
    }

    /// What a `for` goes over. The errors of a pipeline come out there.
    pub(super) fn looped(&mut self, items: &Expr) -> Ty {
        self.in_loop_head = matches!(items.kind, ExprKind::Try(_));
        let is_tried = self.in_loop_head;
        let ty = self.expr(items, None);
        self.in_loop_head = false;
        if let (false, Ty::Pipeline(_, fails)) = (is_tried, &ty)
            && !fails.is_empty()
        {
            let message = format!("this can fail with `{}`", self.show_all(fails));
            self.error_help(items.span, message, "write `try` before it, as in `for x in try ...`");
        }
        if let (false, Some(iterated)) = (is_tried, self.iterated(&ty))
            && !iterated.fails.is_empty()
        {
            let message = format!("this can fail with `{}`", self.show_all(&iterated.fails));
            self.error_help(items.span, message, "write `try` before it, as in `for x in try ...`");
        }
        ty
    }

    pub(super) fn parallel_loop(&mut self, items: &Expr, at_once: Option<&Expr>, work: &Expr, span: Span) {
        self.impure(span, "starts parallel tasks".into());
        let ty = self.expr(items, None);
        let item = match ty {
            Ty::List(item) | Ty::Set(item) | Ty::Receiver(item) => *item,
            Ty::Coll(kind, mut types) if !kind.is_map() => types.remove(0),
            Ty::Range => Ty::Int,
            Ty::Unknown | Ty::Never => Ty::Unknown,
            _ => {
                let message = format!("`parallel for` cannot go over `{}`", self.show(&ty));
                self.error_help(items.span, message, "a list, a set, a range or the receiver of a channel is needed");
                Ty::Unknown
            }
        };
        self.must_be_sendable(&item, "the elements cannot go to parallel tasks", items.span);
        if let Some(at_once) = at_once {
            self.check(at_once, &Ty::Int);
        }
        let ExprKind::Closure { params, body, .. } = &work.kind else { return };
        let wanted = Ty::Func { sendable: false, params: vec![item], result: Box::new(Ty::Void), fails: Vec::new() };
        self.open_border(true);
        self.opens_parallel_for = true;
        let ty = self.separate(|c| c.closure(params, &[], body, Some(&wanted), work.span));
        let border = self.body.borders.pop().expect("added above");
        self.close_border(border, work.span);
        if let Ty::Func { fails, .. } = ty {
            for fail in &fails {
                self.must_be_sendable(fail, "an error of this work cannot leave its task", span);
            }
            self.leave_with(fails, span);
        }
    }

    /// `parallel (a, b)`. Each of `works` is a closure around what was written.
    pub(super) fn parallel_values(&mut self, works: &[Expr], expected: Option<&Ty>, span: Span) -> Ty {
        self.impure(span, "starts parallel tasks".into());
        if works.len() < 2 {
            self.error_help(span, "`parallel` needs at least two values", "write something like `parallel (load(a), load(b))`");
        }
        let expected = match expected.map(Ty::present) {
            Some(Ty::Tuple(types)) if types.len() == works.len() => types.iter().map(Some).collect(),
            _ => vec![None; works.len()],
        };
        let (mut results, mut fails) = (Vec::new(), Vec::new());
        for (work, expected) in works.iter().zip(expected) {
            let ExprKind::Closure { params, body, .. } = &work.kind else { continue };
            let place = if let Body_::Expr(value) = &**body { value.span } else { work.span };
            let wanted = expected.map(|ty| Ty::Func { sendable: false, params: Vec::new(), result: Box::new(ty.clone()), fails: Vec::new() });
            self.open_border(true);
            let ty = self.separate(|c| c.closure(params, &[], body, wanted.as_ref(), work.span));
            let border = self.body.borders.pop().expect("added above");
            self.close_border(border, work.span);
            if let Ty::Task(result, more) = self.task_of(ty, place, "") {
                results.push(*result);
                fails.extend(more);
            }
        }
        self.leave_with(fails, span);
        match results.iter().filter(|r| **r == Ty::Void).count() {
            n if n == results.len() => Ty::Void,
            0 => Ty::Tuple(results),
            _ => {
                self.error_help(span, "some of these give a value, and others do not", "use `parallel` once for each kind");
                Ty::Unknown
            }
        }
    }

    /// The task that runs a function of this type.
    fn spawned(&mut self, ty: Ty, span: Span, scope_name: &str, form: &str) -> Ty {
        let task = self.task_of(ty, span, form);
        if let Ty::Task(_, fails) = &task {
            self.scope_fails(scope_name, fails, span);
        }
        task
    }

    fn task_of(&mut self, ty: Ty, span: Span, form: &str) -> Ty {
        let Ty::Func { params, result, fails, .. } = ty else { return Ty::Unknown };
        if !params.is_empty() {
            self.error_help(span, "`spawn` takes one closure without parameters", form);
            return Ty::Unknown;
        }
        let result = if *result == Ty::Never { Ty::Void } else { *result };
        self.must_be_sendable(&result, "the result of this task cannot leave it", span);
        for fail in &fails {
            self.must_be_sendable(fail, "an error of this task cannot leave it", span);
        }
        Ty::Task(Box::new(result), fails)
    }

    /// Notes that tasks of a scope can fail with these errors.
    fn scope_fails(&mut self, scope: &str, fails: &[Ty], span: Span) {
        if let Some((_, all)) = self.body.scopes.iter_mut().rev().find(|(n, _)| n == scope) {
            for fail in fails {
                if !all.contains(fail) {
                    all.push(fail.clone());
                }
            }
        } else if fails.iter().any(|f| !f.is_unknown()) {
            // The error would leave the scope, whose owner would not know of it.
            let message = format!("this task can fail with `{}`, and `{scope}` belongs to the caller", self.show_all(fails));
            self.error_help(span, message, "handle the error inside the task with `catch`");
        }
    }

    /// The task for `s.start(...)` or `ui.start(...)`. It stays on its thread, so it can use everything.
    pub(super) fn started_task(&mut self, args: &[Arg], form: &str, span: Span) -> Ty {
        let message = "`start` takes one function without parameters";
        let [Arg { label: None, value }] = args else {
            self.quiet_args(args);
            self.error_help(span, message, form);
            return Ty::Unknown;
        };
        let function = Ty::Func { sendable: false, params: Vec::new(), result: Box::new(Ty::Void), fails: Vec::new() };
        // Only the number of parameters is known, so a closure gets nothing else to go by.
        let expected = matches!(&value.kind, ExprKind::Closure { params, .. } if !params.is_empty()).then_some(&function);
        let count = self.errors.len();
        match self.separate(|c| c.expr(value, expected)) {
            Ty::Unknown => Ty::Unknown,
            Ty::Func { params, result, fails, .. } if params.is_empty() => {
                Ty::Task(Box::new(if *result == Ty::Never { Ty::Void } else { *result }), fails)
            }
            _ => {
                if self.errors.len() == count {
                    self.error_help(value.span, message, form);
                }
                Ty::Unknown
            }
        }
    }

    /// Checks what a parallel task uses from around it.
    fn close_border(&mut self, border: Border, span: Span) {
        for (name, place) in &border.names {
            if let Some(index) = self.local(name) {
                if let Some(carried) = self.body.locals[index].carried.clone() {
                    if let Some(why) = &carried.problem {
                        self.error_help(*place, format!("`{name}` cannot go to a parallel task, because {why}"), COPY);
                    }
                    self.send_locals(&carried, *place);
                    continue;
                }
                let ty = self.body.locals[index].ty.clone();
                self.must_be_sendable(&ty, &format!("`{name}` cannot go to a parallel task"), *place);
            }
        }
        if let (Some(place), Some(this)) = (border.this, self.body.this.clone()) {
            self.must_be_sendable(&this, "`self` cannot go to a parallel task", place);
        }
        let names = border.names.into_iter().map(|(name, _)| name).collect();
        self.captures.insert(span, Captures { names, this: border.this.is_some() });
    }

    pub(super) fn open_border(&mut self, is_task: bool) {
        self.body.borders.push(Border { is_task, size: self.body.locals.len(), names: Vec::new(), this: None, changes: None });
    }

    /// Notes what a closure uses from around it, and whether that can go to a parallel task.
    pub(super) fn close_closure(&mut self, span: Span) {
        let border = self.body.borders.pop().expect("opened before");
        let mut problem = border.changes.map(|name| format!("it changes `{name}`, which is outside it"));
        let mut locals = Vec::new();
        for (name, _) in &border.names {
            let Some(index) = self.local(name) else { continue };
            locals.push(index);
            let local = &self.body.locals[index];
            let why = match &local.carried {
                Some(carried) => carried.problem.clone(),
                None => self.unsendable(&local.ty, &mut Vec::new()),
            };
            problem = problem.or_else(|| why.map(|why| format!("it uses `{name}`, and {why}")));
        }
        if let (Some(_), Some(this)) = (border.this, &self.body.this) {
            problem = problem.or_else(|| self.unsendable(this, &mut Vec::new()).map(|why| format!("it uses `self`, and {why}")));
        }
        let names = border.names.into_iter().map(|(name, _)| name).collect();
        self.captures.insert(span, Captures { names, this: border.this.is_some() });
        self.carried.insert(span, Carried { problem, locals });
    }

    /// What is known about the function that an expression gives, if it is a closure or names one.
    fn carried_by(&self, expr: &Expr) -> Option<Carried> {
        match &expr.kind {
            ExprKind::Closure { .. } => self.carried.get(&expr.span).cloned(),
            ExprKind::Name(name) => match self.local(name) {
                Some(index) => {
                    let mut carried = self.body.locals[index].carried.clone()?;
                    carried.locals.push(index);
                    Some(carried)
                }
                None => match self.globals.get(&expr.span) {
                    Some(Global::Function(id)) if self.functions[*id].foreign.is_none() => Some(Carried { problem: None, locals: Vec::new() }),
                    _ => None,
                },
            },
            _ => None,
        }
    }

    /// Declares a name, and remembers what is known about the function that it starts with.
    pub(super) fn declare_carried(&mut self, name: &Name, ty: Ty, kind: Kind, value: Option<&Expr>) {
        let is_plain = matches!(ty.present(), Ty::Func { sendable: false, .. });
        let carried = value.filter(|_| is_plain).and_then(|v| self.carried_by(v));
        let is_sequence = ty.id() == Some(ITERATE) && value.is_some_and(|v| self.is_fresh(v));
        let is_new = matches!(&ty, Ty::Buffer(_))
            && matches!(value.map(|v| &v.kind), Some(ExprKind::Call { function, .. }) if function.kind == ExprKind::Name("Buffer".into()));
        self.declare(name, ty, kind);
        let local = self.body.locals.last_mut().expect("just declared");
        local.carried = carried;
        local.buffer = (is_new || is_sequence).then(|| buffers::Private { is_sequence, ..Default::default() });
    }

    /// The type of a function where a `sendable` one is expected: marked if it can go to a parallel task.
    pub(super) fn as_sendable(&mut self, expr: &Expr, ty: Ty, expected: Option<&Ty>) -> Ty {
        let Some(Ty::Func { sendable: true, .. }) = expected.map(Ty::present) else { return ty };
        let Ty::Func { sendable: false, params, result, fails } = ty else { return ty };
        let carried = self.carried_by(expr);
        let problem = carried.as_ref().map_or(Some(ANY_FUNCTION.to_string()), |c| c.problem.clone());
        let sendable = problem.is_none();
        match problem {
            Some(why) => {
                self.stuck.insert(expr.span, why);
            }
            None => self.send_locals(&carried.expect("known to be sendable"), expr.span),
        }
        Ty::Func { sendable, params, result, fails }
    }

    /// These names go to a parallel task, so they may not change.
    fn send_locals(&mut self, carried: &Carried, span: Span) {
        for &index in &carried.locals {
            self.body.locals[index].sent.get_or_insert(span);
            if let Some(inner) = self.body.locals[index].carried.clone() {
                self.send_locals(&inner, span);
            }
        }
    }

    pub(super) fn uses_local(&mut self, index: usize, span: Span) {
        let local = &mut self.body.locals[index];
        for border in self.body.borders.iter_mut().filter(|b| index < b.size) {
            if border.is_task {
                local.sent.get_or_insert(span);
            }
            if !border.names.iter().any(|(n, _)| *n == local.name) {
                border.names.push((local.name.clone(), span));
            }
        }
    }

    pub(super) fn uses_self(&mut self, span: Span) {
        for border in &mut self.body.borders {
            border.this.get_or_insert(span);
        }
    }

    pub(super) fn changes_local(&mut self, index: usize, span: Span) {
        let name = &self.body.locals[index].name;
        for border in self.body.borders.iter_mut().filter(|b| index < b.size) {
            border.changes.get_or_insert_with(|| name.clone());
        }
        if self.body.borders.iter().any(|b| b.is_task && index < b.size) {
            let message = format!("a parallel task cannot change `{}`, which is outside it", self.body.locals[index].name);
            self.error_help(span, message, "return the new value from the task, or send it through a channel");
        } else {
            self.body.locals[index].assigned = true;
        }
    }
}
