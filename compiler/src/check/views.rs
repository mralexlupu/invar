//! Checks views: which widgets there are, what each accepts, and what a view may contain.

use super::*;
use crate::ui::Kind as Widget;

/// What a widget's parameter accepts.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Wants {
    Text,
    Bool,
    Number,
    /// Anything that tells widgets apart.
    Key,
    /// A function without parameters.
    Handler,
    /// Keys, written out.
    Shortcut,
    /// A call of an action, which is described and not run.
    Action,
    Bind,
}

pub(crate) struct WidgetInfo {
    pub name: &'static str,
    pub kind: Widget,
    /// The ones that every widget has are in `COMMON`.
    pub params: &'static [(&'static str, Wants)],
    /// How many of the parameters must be given.
    required: usize,
}

const COMMON: &[(&str, Wants)] =
    &[("width", Wants::Number), ("height", Wants::Number), ("grow", Wants::Number), ("key", Wants::Key)];

const fn widget(name: &'static str, kind: Widget, params: &'static [(&'static str, Wants)], required: usize) -> WidgetInfo {
    WidgetInfo { name, kind, params, required }
}

const SPACED: &[(&str, Wants)] = &[("spacing", Wants::Number)];
const FIELD: &[(&str, Wants)] = &[("bind", Wants::Bind), ("hint", Wants::Text)];
const LINE_FIELD: &[(&str, Wants)] = &[("bind", Wants::Bind), ("hint", Wants::Text), ("on_enter", Wants::Handler)];
const TEXT: &[(&str, Wants)] = &[("text", Wants::Text)];

const WIDGETS: &[WidgetInfo] = &[
    widget("Column", Widget::Column, SPACED, 0),
    widget("Row", Widget::Row, SPACED, 0),
    widget("Scroll", Widget::Scroll, SPACED, 0),
    widget("Spacer", Widget::Spacer, &[], 0),
    widget("Text", Widget::Text, TEXT, 1),
    widget("Heading", Widget::Heading, TEXT, 1),
    widget(
        "Button",
        Widget::Button,
        &[("text", Wants::Text), ("on_click", Wants::Handler), ("action", Wants::Action), ("shortcut", Wants::Shortcut)],
        1,
    ),
    widget(
        "ListItem",
        Widget::ListItem,
        &[("text", Wants::Text), ("on_click", Wants::Handler), ("action", Wants::Action), ("selected", Wants::Bool)],
        1,
    ),
    widget("Checkbox", Widget::Checkbox, &[("text", Wants::Text), ("bind", Wants::Bind)], 2),
    widget("TextField", Widget::TextField, LINE_FIELD, 1),
    widget("TextArea", Widget::TextArea, FIELD, 1),
    widget("NumberField", Widget::NumberField, LINE_FIELD, 1),
    widget("DateField", Widget::DateField, LINE_FIELD, 1),
];

pub(crate) fn find_widget(name: &str) -> Option<&'static WidgetInfo> {
    WIDGETS.iter().find(|w| w.name == name)
}

/// The place of a widget in the list, for the code that makes it.
pub(crate) fn widget_place(name: &str) -> Option<usize> {
    WIDGETS.iter().position(|w| w.name == name)
}

pub(crate) fn widget_at(place: usize) -> &'static WidgetInfo {
    &WIDGETS[place]
}

impl WidgetInfo {
    /// The parameter that an argument is for, by its label or its position.
    pub fn param(&self, label: Option<&str>, position: usize) -> Option<(&'static str, Wants)> {
        match label {
            Some(label) => self.params.iter().chain(COMMON).find(|(name, _)| *name == label).copied(),
            // A binding is always written out, because it works in both directions.
            None => self.params.get(position).filter(|(_, wants)| *wants != Wants::Bind).copied(),
        }
    }
}

/// A `view`, and the entity it belongs to.
pub(crate) struct ViewInfo<'a> {
    pub decl: &'a View,
    pub owner: Option<usize>,
    module: usize,
    params: Vec<ParamInfo>,
}

impl ViewInfo<'_> {
    pub fn name(&self) -> &str {
        self.decl.name.as_ref().map_or("", |n| &n.text)
    }
}

impl<'a> Checker<'a> {
    pub(super) fn declare_view(&mut self, view: &'a View, owner: Option<usize>, span: Span) {
        let name = view.name.as_ref().map_or("", |n| &n.text);
        let is_taken = match owner {
            Some(_) => self.views.iter().any(|v| v.owner == owner && v.name() == name),
            None => self.names.views.contains_key(name),
        };
        if is_taken {
            // `declare_entity` reports repeated names.
            if name.is_empty() && owner.is_some() {
                self.error_help(span, "this entity already has a view without a name", "give this one a name, as in `view details() { ... }`");
            }
            return;
        }
        if name.is_empty() && owner.is_none() {
            return self.error_help(span, "a view outside an entity needs a name", "write `view row(Todo todo) { ... }`");
        }
        let params = self.params(&view.params, "parameter");
        if owner.is_none() {
            self.names.views.insert(name.to_string(), self.views.len());
        }
        self.views.push(ViewInfo { decl: view, owner, module: self.module, params });
    }

    /// The view that a name stands for here: the entity's own, or one outside entities.
    fn view(&self, name: &str) -> Option<usize> {
        let this = self.body.this.as_ref().and_then(Ty::id);
        let own = this.and_then(|id| self.views.iter().position(|v| v.owner == Some(id) && v.name() == name));
        own.or_else(|| self.names.views.get(name).copied())
    }

    pub(super) fn has_main_view(&self, id: usize) -> bool {
        self.views.iter().any(|v| v.owner == Some(id) && v.name().is_empty())
    }

    pub(super) fn is_view(&self, name: &str) -> bool {
        self.names.views.contains_key(name) || self.views.iter().any(|v| v.module == self.module && v.name() == name)
    }

    pub(super) fn check_views(&mut self) {
        for i in 0..self.views.len() {
            let module = self.views[i].module;
            self.enter(module);
            let ViewInfo { decl, owner, params, .. } = &self.views[i];
            let (decl, owner, params) = (*decl, owner.map(|id| self.whole_type(id)), params.clone());
            let generics = owner.as_ref().and_then(Ty::id).map_or(Vec::new(), |id| self.types[id].generics.clone());
            let node = self.node();
            self.check_defaults(node, &generics, &decl.params);
            let span = decl.name.as_ref().map_or(decl.body.span, |n| n.span);
            let what = if decl.name.is_some() { format!("the view `{}`", self.views[i].name()) } else { "a view".into() };
            self.must_be_pure.push((node, span, what));
            self.fresh_body(node, owner, Some(Vec::new()), |c| {
                c.body.generics = generics;
                c.body.in_view = true;
                c.body.view_node = Some(node);
                for (param, info) in decl.params.iter().zip(params) {
                    c.declare(&param.name, info.ty, Kind::Parameter);
                }
                c.view_block(&decl.body);
            });
        }
    }

    pub(super) fn view_block(&mut self, block: &Block) {
        self.scoped(|c| {
            for stmt in &block.stmts {
                c.view_stmt(stmt);
            }
        });
    }

    fn view_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Declare { constant: true, .. } | StmtKind::For { .. } => self.stmt(stmt),
            StmtKind::Declare { names, .. } => {
                self.stmt(stmt);
                let help = "a view runs again after every change; add `!`, or make it a field of the entity";
                self.error_help(names[0].span, "a view has no variables", help);
            }
            StmtKind::Widget { widget, children } => match &widget.kind {
                ExprKind::Name(name) => self.widget(name, widget.span, &[], Some(children), stmt.span),
                ExprKind::Call { function, args, .. } => match &function.kind {
                    ExprKind::Name(name) => self.widget(name, function.span, args, Some(children), stmt.span),
                    _ => self.error(widget.span, "this is not a widget"),
                },
                _ => self.error(widget.span, "this is not a widget"),
            },
            StmtKind::Expr(expr) => self.view_expr(expr),
            _ => self.not_in_view(stmt.span),
        }
    }

    fn not_in_view(&mut self, span: Span) {
        let help = "do it in a `func`, and give that to a button";
        self.error_help(span, "a view only describes what is shown, so this cannot be here", help);
    }

    fn view_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::If { name, condition, then, otherwise } => {
                self.branches(name, condition, |c| c.view_block(then), |c| {
                    if let Some(otherwise) = otherwise {
                        c.view_expr(otherwise);
                    }
                });
            }
            ExprKind::Match { value, arms } => {
                self.match_arms(value, arms, expr.span, |c, body| {
                    c.view_expr(body);
                    Ty::Void
                });
            }
            ExprKind::Block(block) => self.view_block(block),
            ExprKind::Return(None) | ExprKind::Break | ExprKind::Continue => self.expr_stmt(expr),
            ExprKind::Name(name) if find_widget(name).is_some() => self.widget(name, expr.span, &[], None, expr.span),
            ExprKind::Call { function, args, .. } => match &function.kind {
                ExprKind::Name(name) if self.local(name).is_none() => match self.view(name) {
                    Some(view) => {
                        self.globals.insert(function.span, Global::View(view));
                        let ViewInfo { params, .. } = &self.views[view];
                        self.build(name, params.clone(), args, expr.span);
                    }
                    None if find_widget(name).is_some() => self.widget(name, function.span, args, None, expr.span),
                    None if name.starts_with(char::is_uppercase) => self.unknown_widget(name, function.span, args),
                    None => self.not_a_widget(expr),
                },
                _ => self.not_a_widget(expr),
            },
            _ => self.not_a_widget(expr),
        }
    }

    fn not_a_widget(&mut self, expr: &Expr) {
        let count = self.errors.len();
        let mut inner = expr;
        while let ExprKind::Try(value) = &inner.kind {
            inner = value;
        }
        // What is wrong inside it matters more than that it is here, except that it does something.
        let (ty, _) = self.later(|c| c.collect(|c| c.expr(inner, None)));
        if self.errors.len() > count || ty == Ty::Unknown {
            return;
        }
        match ty {
            Ty::Str => self.error_help(expr.span, "text needs a widget to show it", "write `Text(...)` around it"),
            Ty::Void => self.not_in_view(expr.span),
            _ => {
                let message = format!("this is `{}`, not a widget", self.show(&ty));
                self.error(expr.span, message);
            }
        }
    }

    fn unknown_widget(&mut self, name: &str, span: Span, args: &[Arg]) {
        self.quiet_args(args);
        let diag = Diag::new(span, format!("there is no widget `{name}`"));
        self.errors.push(suggest(diag, name, WIDGETS.iter().map(|w| w.name)));
    }

    /// `at` is the place of the name, and `span` that of the whole widget.
    fn widget(&mut self, name: &str, at: Span, args: &[Arg], children: Option<&Block>, span: Span) {
        let Some(info) = find_widget(name) else {
            if self.view(name).is_some() {
                self.error(at, format!("`{name}` is a view, and those hold no other widgets"));
            } else {
                self.unknown_widget(name, at, args);
            }
            return;
        };
        let mut given: Vec<&str> = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let label = arg.label.as_ref();
            let Some((param, wants)) = info.param(label.map(|l| l.text.as_str()), i) else {
                self.quiet_args(std::slice::from_ref(arg));
                match label {
                    Some(label) => {
                        let diag = Diag::new(label.span, format!("`{name}` has no `{}`", label.text));
                        let known = info.params.iter().chain(COMMON).map(|(n, _)| *n);
                        self.errors.push(suggest(diag, &label.text, known));
                    }
                    None if info.params.get(i).is_some_and(|(_, w)| *w == Wants::Bind) => {
                        self.error_help(arg.value.span, "a binding needs its label", "write `bind: ...`");
                        given.push("bind");
                    }
                    None => self.error(arg.value.span, format!("`{name}` does not take this value")),
                }
                continue;
            };
            if given.contains(&param) {
                self.error(arg.value.span, format!("`{param}` is given twice"));
                continue;
            }
            given.push(param);
            self.separate(|c| c.widget_argument(info, wants, &arg.value));
        }
        for (param, _) in info.params[..info.required].iter().filter(|(p, _)| !given.contains(p)) {
            self.error_help(at, format!("`{name}` needs `{param}`"), format!("add `{param}: ...`"));
        }
        match (given.contains(&"on_click"), given.contains(&"action")) {
            (true, true) => self.error_help(at, format!("this `{name}` has both `on_click` and `action`"), "keep one of them"),
            (false, false) if info.kind == Widget::Button => {
                self.error_help(at, "this button does nothing", "add a function to call, or `action: ...`");
            }
            _ => {}
        }
        if let Some(children) = children {
            if info.kind.holds_widgets() {
                self.view_block(children);
            } else {
                self.error_help(span, format!("`{name}` holds no other widgets"), "use `Column`, `Row` or `Scroll` to group them");
            }
        }
    }

    /// Looks at the names in a value that is wrong anyway.
    fn quietly_checked(&mut self, value: &Expr) {
        let count = self.errors.len();
        let _ = self.collect(|c| c.expr(value, None));
        self.errors.truncate(count);
    }

    fn widget_argument(&mut self, info: &WidgetInfo, wants: Wants, value: &Expr) {
        match wants {
            Wants::Text => self.check(value, &Ty::Str),
            Wants::Bool => self.check(value, &Ty::Bool),
            Wants::Number => self.check(value, &Ty::Int),
            Wants::Shortcut => {
                let text = match &value.kind {
                    ExprKind::Str(parts) => match &parts[..] {
                        [StrPart::Text(text)] => Some(text),
                        _ => None,
                    },
                    _ => None,
                };
                match text.map(|text| crate::ui::Shortcut::parse(text)) {
                    Some(Ok(_)) => self.check(value, &Ty::Str),
                    Some(Err(help)) => self.error_help(value.span, "this cannot be a shortcut", help),
                    None => {
                        self.quietly_checked(value);
                        self.error_help(value.span, "a shortcut has to be written out", "write something like `\"Ctrl+S\"`");
                    }
                }
            }
            Wants::Key => {
                let ty = self.expr(value, None);
                if ty.is_optional() || !self.satisfies(&ty, &Bound::Hash) {
                    let message = format!("`{}` cannot be a key", self.show(&ty));
                    self.error_help(value.span, message, "use something that is always there and stays the same, such as an `id`");
                }
            }
            Wants::Handler => self.later(|c| {
                let wanted = Ty::Func { pure: false, sendable: false, params: Vec::new(), result: Box::new(Ty::Void), fails: Vec::new() };
                match c.expr(value, Some(&wanted)) {
                    Ty::Func { params, .. } if params.is_empty() => {}
                    Ty::Unknown => {}
                    Ty::Func { .. } => {
                        c.error_help(value.span, "this function needs values", "wrap it, as in `() => name(value)`");
                    }
                    ty => {
                        let message = format!("a function is needed here, and this is `{}`", c.show(&ty));
                        c.error_help(value.span, message, "to call something on a click, write `() => ...` before it");
                    }
                }
            }),
            Wants::Action => {
                let count = self.errors.len();
                let is_action = self.later(|c| {
                    c.body.last_action = None;
                    c.collect(|c| c.expr(value, None));
                    c.body.last_action == Some(value.span)
                });
                match &value.kind {
                    ExprKind::Call { function, args, .. } if is_action => {
                        // The action waits for a click, but its values are read now.
                        if let ExprKind::Member { object, .. } = &function.kind {
                            self.silent(object);
                        }
                        args.iter().for_each(|arg| {
                            self.silent(&arg.value);
                        });
                    }
                    _ if self.errors.len() > count => {}
                    _ => self.error_help(value.span, "this is not a call of an action", "use `on_click: () => ...` for other code"),
                }
            }
            Wants::Bind => self.binding(info, value),
        }
    }

    /// Checks code that a view mentions but does not run, so it does not have to be pure.
    fn later<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let node = self.node();
        let outer = std::mem::replace(&mut self.body.node, node);
        let result = run(self);
        self.body.node = outer;
        result
    }

    /// Checks something that a widget or a `for var` in a view changes later.
    pub(super) fn bound_place(&mut self, place: &Expr) -> Option<Ty> {
        let outer = std::mem::replace(&mut self.body.binding, true);
        let ty = self.later(|c| c.place(place));
        self.body.binding = outer;
        ty
    }

    fn binding(&mut self, info: &WidgetInfo, place: &Expr) {
        // The widget also shows the value, which must be pure.
        self.silent(place);
        let Some(ty) = self.bound_place(place) else { return };
        let (fits, wanted) = match info.kind {
            Widget::Checkbox => (ty == Ty::Bool, "`Bool`"),
            Widget::NumberField => (ty.is_number(), "number"),
            Widget::DateField => (ty == Ty::Date, "`Date`"),
            _ => (ty == Ty::Str, "`String`"),
        };
        if fits || ty == Ty::Unknown {
            return;
        }
        let diag = Diag::new(place.span, format!("`{}` changes a {wanted}, and this is `{}`", info.name, self.show(&ty)));
        let other = match ty {
            Ty::Str => "TextField",
            Ty::Date => "DateField",
            Ty::Bool => "Checkbox",
            Ty::Int | Ty::Sized(_) | Ty::Float | Ty::Decimal => "NumberField",
            _ => return self.errors.push(diag),
        };
        self.errors.push(diag.help(format!("use `{other}`")));
    }
}
