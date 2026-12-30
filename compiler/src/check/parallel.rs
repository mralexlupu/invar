//! Scopes and the tasks they start. A parallel task gets copies, so only values that nobody can change may cross.

use super::*;

/// A closure that runs as a parallel task.
pub(super) struct Border {
    /// Names before this place in the list belong to the code around it.
    size: usize,
    /// The names from there that it uses, and where it first does.
    names: Vec<(String, Span)>,
    this: Option<Span>,
}

const COPY: &str = "copy what the task needs, such as fields or an `id`, into constants first";

impl Checker<'_> {
    /// `Bytes`, `Task<T>`, `Sender<T>` or `Receiver<T>`
    pub(super) fn parallel_type(&mut self, name: &str, args: &[Type], span: Span) -> Ty {
        match (name, args) {
            ("Bytes", []) => Ty::Bytes,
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
            ("Sender" | "Receiver", _) => {
                self.error_help(span, format!("`{name}` needs the type of its values"), format!("write something like `{name}<Int>`"));
                Ty::Unknown
            }
            _ => {
                self.error(span, format!("`{name}` does not take these types in `< >`"));
                Ty::Unknown
            }
        }
    }

    /// Why a value of this type cannot go to another task, if it cannot.
    fn unsendable(&self, ty: &Ty, open: &mut Vec<usize>) -> Option<String> {
        let mut named = Vec::new();
        let mut problem = None;
        ty.any(&mut |t| {
            match t {
                Ty::Named(id) => named.push(*id),
                Ty::Func { .. } => problem = Some("a function may use anything".to_string()),
                Ty::Param(name) => problem = Some(format!("`{name}` can be any type")),
                Ty::Pointer => problem = Some("only C knows what a `Pointer` leads to".into()),
                Ty::Task(..) | Ty::Scope => problem = Some("a task belongs to the scope that started it".into()),
                _ => {}
            }
            problem.is_some()
        });
        problem.or_else(|| {
            named.into_iter().find_map(|id| {
                if open.contains(&id) {
                    return None;
                }
                open.push(id);
                let name = &self.types[id].name;
                let parts: Vec<&Ty> = match &self.types[id].kind {
                    TypeKindInfo::Data(fields) => fields.iter().map(|f| &f.ty).collect(),
                    TypeKindInfo::Enum(all) => all.iter().flat_map(|(_, f)| f.iter().map(|f| &f.ty)).collect(),
                    TypeKindInfo::Distinct(base) => vec![base],
                    TypeKindInfo::Trait(_) => return Some(format!("`{name}` can be any type")),
                    TypeKindInfo::Entity(info) => {
                        let what = if info.is_store { "a store" } else { "an entity" };
                        return Some(format!("`{name}` is {what}, which belongs to the task that made it"));
                    }
                };
                parts.into_iter().find_map(|t| self.unsendable(t, open))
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
        if name.text == "start" {
            self.impure(span, "starts a task".into());
            let ty = self.started_task(args, &format!("write a function here, as in `{scope_name}.start(load)`"), span);
            if let Ty::Task(_, fails) = &ty {
                self.scope_fails(&scope_name, fails);
            }
            return ty;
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
            ExprKind::Closure { params, body } if params.is_empty() => {
                self.body.borders.push(Border { size: self.body.locals.len(), names: Vec::new(), this: None });
                let ty = self.separate(|c| c.closure(params, body, None, value.span));
                let border = self.body.borders.pop().expect("added above");
                self.close_border(border, value.span);
                ty
            }
            ExprKind::Name(function) if self.local(function).is_none() && self.names.functions.contains_key(function) => {
                let ty = self.separate(|c| c.expr(value, None));
                if self.functions[self.names.functions[function]].foreign.is_some() {
                    self.error_help(value.span, format!("`{function}` is foreign code"), "write a closure that calls it inside `unsafe`");
                    return Ty::Unknown;
                }
                ty
            }
            _ => {
                self.separate(|c| c.expr(value, Some(&Ty::Unknown)));
                self.error_help(value.span, "`spawn` takes one closure without parameters", form);
                return Ty::Unknown;
            }
        };
        let Ty::Func { params, result, fails } = ty else { return Ty::Unknown };
        if !params.is_empty() {
            self.error_help(value.span, "`spawn` takes one closure without parameters", form);
            return Ty::Unknown;
        }
        let result = if *result == Ty::Never { Ty::Void } else { *result };
        self.must_be_sendable(&result, "the result of this task cannot leave it", value.span);
        for fail in &fails {
            self.must_be_sendable(fail, "an error of this task cannot leave it", value.span);
        }
        self.scope_fails(&scope_name, &fails);
        Ty::Task(Box::new(result), fails)
    }

    fn scope_fails(&mut self, scope: &str, fails: &[Ty]) {
        if let Some((_, all)) = self.body.scopes.iter_mut().rev().find(|(n, _)| n == scope) {
            for fail in fails {
                if !all.contains(fail) {
                    all.push(fail.clone());
                }
            }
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
        let function = Ty::Func { params: Vec::new(), result: Box::new(Ty::Void), fails: Vec::new() };
        // Only the number of parameters is known, so a closure gets nothing else to go by.
        let expected = matches!(&value.kind, ExprKind::Closure { params, .. } if !params.is_empty()).then_some(&function);
        let count = self.errors.len();
        match self.separate(|c| c.expr(value, expected)) {
            Ty::Unknown => Ty::Unknown,
            Ty::Func { params, result, fails } if params.is_empty() => {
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

    pub(super) fn uses_local(&mut self, index: usize, span: Span) {
        let local = &mut self.body.locals[index];
        for border in self.body.borders.iter_mut().filter(|b| index < b.size) {
            local.sent.get_or_insert(span);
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
        if self.body.borders.iter().any(|b| index < b.size) {
            let message = format!("a parallel task cannot change `{}`, which is outside it", self.body.locals[index].name);
            self.error_help(span, message, "return the new value from the task, or send it through a channel");
        } else {
            self.body.locals[index].assigned = true;
        }
    }
}
