//! Lists, maps, sets, tuples and ranges, and changing a part of a value.

use super::*;

/// How LLVM writes the start of a list: its elements and how many there are.
const LIST: &str = "{ i64, ptr, ptr, i64 }";
const RANGE: &str = "{ i128, i128, i128 }";

/// A variable, or a part of one, that is assigned.
#[derive(Clone)]
pub(super) struct Place {
    /// The address of the variable, or of the field of an entity.
    root: String,
    /// For a field, what notes its value before a change, in case the action has to be undone.
    save: Option<String>,
    /// For a field, its entity and name.
    pub(super) origin: Option<(Val, String)>,
    ty: Ty,
    pub(super) steps: Vec<Step>,
}

#[derive(Clone)]
pub(super) enum Step {
    Field(usize),
    Index(Val, Span),
}

/// What a `for var` does with its element at the end of each round: if the names in the pattern have other values, it goes
/// back into the list.
#[derive(Clone)]
pub(super) struct Return<'a> {
    pattern: &'a Pattern,
    names: Vec<Local>,
    item: Val,
    list: Place,
    /// The variable that holds the place in the list.
    index: String,
    span: Span,
}

fn list_of(ty: Ty) -> Ty {
    Ty::List(Box::new(ty))
}

impl<'a> Writer<'a> {
    // ------------------------------------------------------------ Describing types

    pub(super) fn type_number(&mut self, ty: &Ty) -> usize {
        let next = self.numbers.len();
        *self.numbers.entry(ty.clone()).or_insert(next)
    }

    /// The name of what describes an element of a collection.
    pub(super) fn type_name(&mut self, ty: &Ty) -> String {
        let name = format!("@t{}", self.type_number(ty));
        if self.wanted.insert(name.clone()) {
            self.jobs.push(Job::Type(ty.clone(), name.clone()));
        }
        name
    }

    /// The name of the kind of a collection or tuple.
    pub(super) fn shape_name(&mut self, ty: &Ty) -> String {
        let name = format!("@s{}", self.type_number(ty));
        if self.wanted.insert(name.clone()) {
            self.jobs.push(Job::Shape(ty.clone(), name.clone()));
        }
        name
    }

    pub(super) fn element_type(&mut self, ty: &Ty, name: &str) -> Made<()> {
        let span = Span::default();
        let written = self.known(ty, span)?;
        let load = |w: &mut Self, place: &str| Val::new(ty.clone(), w.value(format!("load {written}, ptr {place}")));
        let mut functions = Vec::new();
        for what in ["keep", "drop"] {
            if self.dropper(ty).is_none() {
                functions.push("ptr null".to_string());
                continue;
            }
            let value = load(self, "%a");
            if what == "keep" { self.keep(&value) } else { self.drop_value(&value) }
            self.end_with("ret void");
            self.finish(&format!("void {name}.{what}(ptr %a)"));
            functions.push(format!("ptr {name}.{what}"));
        }
        let value = load(self, "%a");
        self.keep(&value);
        let text = self.show(value, true, span)?;
        self.end_with(&format!("ret ptr {}", text.code));
        self.finish(&format!("ptr {name}.show(ptr %a)"));

        let (a, b) = (load(self, "%a"), load(self, "%b"));
        let same = self.equal(&a, &b, span)?;
        self.end_with(&format!("ret i1 {same}"));
        self.finish(&format!("zeroext i1 {name}.equal(ptr %a, ptr %b)"));

        let value = load(self, "%a");
        let hash = self.hash(&value, span)?;
        self.end_with(&format!("ret i64 {hash}"));
        self.finish(&format!("i64 {name}.hash(ptr %a)"));
        functions.extend(["show", "equal", "hash"].map(|f| format!("ptr {name}.{f}")));

        let (a, b) = (load(self, "%a"), load(self, "%b"));
        let order = self.order(&a, &b, span)?;
        functions.push(match order {
            Some(order) => {
                self.end_with(&format!("ret i32 {order}"));
                self.finish(&format!("i32 {name}.compare(ptr %a, ptr %b)"));
                format!("ptr {name}.compare")
            }
            None => {
                self.body = Body_::default();
                "ptr null".into()
            }
        });
        let size = self.size_of(&written);
        let _ = writeln!(self.globals, "{name} = internal constant {{ i64, ptr, ptr, ptr, ptr, ptr, ptr, i64 }} {{ i64 {size}, {}, i64 {} }}", functions.join(", "), match self.dropper(ty) {
            Some("invar_drop_object") => 1,
            Some(_) => 2,
            None => 0,
        });
        Ok(())
    }

    pub(super) fn shape(&mut self, ty: &Ty, name: &str) -> Made<()> {
        match ty {
            Ty::List(element) => {
                let element = self.type_name(element);
                let functions = ["@invar_list_free", "null", "@invar_list_show", "@invar_list_equal", "@invar_list_hash"];
                self.declare_kind(name, functions, &self.size_of("{ i64, ptr, ptr, i64, i64 }"), -3, [&element, "null", "null", "null", "0"]);
            }
            Ty::Map(..) | Ty::Set(_) => {
                let (key, value) = match ty {
                    Ty::Map(key, value) => (self.type_name(key), self.type_name(value)),
                    Ty::Set(element) => (self.type_name(element), "null".into()),
                    _ => return refuse(Span::default(), "this"),
                };
                let functions = ["@invar_map_free", "null", "@invar_map_show", "@invar_map_equal", "@invar_map_hash"];
                self.declare_kind(name, functions, &self.size_of("{ i64, ptr, ptr }"), -4, [&key, &value, "null", "null", "0"]);
            }
            Ty::Tuple(types) => {
                let before: Vec<String> = (0..types.len()).map(|i| if i == 0 { "(" } else { ", " }.into()).collect();
                self.write_kind(name, types, &before, ")", -1, None)?;
            }
            Ty::Entry(key, value) => {
                self.write_kind(name, &[(**key).clone(), (**value).clone()], &[String::new(), ": ".into()], "", -1, None)?;
            }
            _ => return refuse(Span::default(), "a value of this type"),
        }
        Ok(())
    }

    /// The same for equal values.
    pub(super) fn hash(&mut self, value: &Val, span: Span) -> Made<String> {
        let ty = self.bare(&value.ty);
        let written = self.known(&ty, span)?;
        let code = &value.code;
        Ok(match &ty {
            Ty::Float | Ty::Range | Ty::Func { .. } => "0".into(),
            _ if self.is_trait(&ty) => "0".into(),
            Ty::Decimal => {
                let parts = [0, 1, 2].map(|i| self.value(format!("extractvalue {written} {code}, {i}")));
                let hash = self.value(format!("call i64 @invar_mix(i64 {}, i64 {})", parts[0], parts[1]));
                self.value(format!("call i64 @invar_mix(i64 {hash}, i64 {})", parts[2]))
            }
            Ty::Optional(inner) if written != "ptr" => {
                let present = self.is_present(value, span)?;
                let inner = Val::new((**inner).clone(), self.value(format!("extractvalue {written} {code}, 1")));
                let hash = self.hash(&inner, span)?;
                self.value(format!("select i1 {present}, i64 {hash}, i64 0"))
            }
            _ if written == "ptr" => {
                let what = if self.dropper(&ty) == Some("invar_drop") { "text" } else { "object" };
                self.value(format!("call i64 @invar_hash_{what}(ptr {code})"))
            }
            _ => {
                let wide = if written == "i64" { code.clone() } else { self.value(format!("zext {written} {code} to i64")) };
                self.value(format!("call i64 @invar_mix(i64 1, i64 {wide})"))
            }
        })
    }

    /// Negative, zero or positive, if the values have an order.
    fn order(&mut self, a: &Val, b: &Val, span: Span) -> Made<Option<String>> {
        let less = match &a.ty {
            Ty::Float => return Ok(Some(self.value(format!("call i32 @invar_compare_float(double {}, double {})", a.code, b.code)))),
            Ty::Str => return Ok(Some(self.value(format!("call i32 @invar_compare(ptr {}, ptr {})", a.code, b.code)))),
            Ty::Int | Ty::Sized(_) | Ty::Char | Ty::Date | Ty::Decimal => self.compare(BinaryOp::Less, a, b, span)?.code,
            _ => return Ok(None),
        };
        let more = self.compare(BinaryOp::Greater, a, b, span)?.code;
        let (less, more) = (self.value(format!("zext i1 {less} to i32")), self.value(format!("zext i1 {more} to i32")));
        Ok(Some(self.value(format!("sub i32 {more}, {less}"))))
    }

    // ------------------------------------------------------------ Making

    pub(super) fn tuple(&mut self, ty: Ty, values: &[Val], span: Span) -> Made {
        self.known(&ty, span)?;
        let kind = self.shape_name(&ty);
        let code = self.object_of(&kind, values, span)?;
        Ok(Val::new(ty, code))
    }

    pub(super) fn empty(&mut self, ty: &Ty, span: Span) -> Made {
        self.known(ty, span)?;
        let kind = self.shape_name(ty);
        let code = match ty {
            Ty::List(_) => format!("call ptr @invar_make_list(ptr {kind}, i64 0)"),
            _ => format!("call ptr @invar_make_map(ptr {kind})"),
        };
        Ok(Val::new(ty.clone(), self.value(code)))
    }

    /// Puts a value where the runtime can find it.
    pub(super) fn spill(&mut self, value: &Val, span: Span) -> Made<String> {
        let ty = self.known(&value.ty, span)?;
        let place = self.place(&ty);
        self.line(format!("store {ty} {}, ptr {place}", value.code));
        Ok(place)
    }

    /// Adds to a list that only the code being written holds. It takes the value over.
    fn push(&mut self, list: &Val, value: &Val, span: Span) -> Made<()> {
        let place = self.spill(value, span)?;
        self.line(format!("call void @invar_list_push(ptr {}, ptr {place})", list.code));
        Ok(())
    }

    /// `[a, b]`, which is a set where a set is expected.
    pub(super) fn list(&mut self, items: &'a [Expr], span: Span) -> Made {
        let ty = self.value_type(span);
        let Some(ty @ (Ty::List(element) | Ty::Set(element))) = ty.as_ref().map(Ty::present) else { return refuse(span, "this list") };
        let pairs: Vec<_> = items.iter().map(|item| (item, Some((**element).clone()))).collect();
        let Some(values) = self.all(&pairs)? else { return Ok(Val::never()) };
        let made = self.empty(ty, span)?;
        for value in &values {
            if matches!(ty, Ty::List(_)) {
                self.push(&made, value, span)?;
            } else {
                let place = self.spill(value, span)?;
                self.line(format!("call void @invar_map_set(ptr {}, ptr {place}, ptr null)", made.code));
            }
        }
        Ok(made)
    }

    pub(super) fn map(&mut self, entries: &'a [(Expr, Expr)], span: Span) -> Made {
        let ty = self.value_type(span);
        let Some(ty @ Ty::Map(key, value)) = ty.as_ref().map(Ty::present) else { return refuse(span, "this map") };
        let pairs: Vec<_> = entries.iter().flat_map(|(k, v)| [(k, Some((**key).clone())), (v, Some((**value).clone()))]).collect();
        let Some(values) = self.all(&pairs)? else { return Ok(Val::never()) };
        let made = self.empty(ty, span)?;
        for pair in values.chunks(2) {
            let (key, value) = (self.spill(&pair[0], span)?, self.spill(&pair[1], span)?);
            self.line(format!("call void @invar_map_set(ptr {}, ptr {key}, ptr {value})", made.code));
        }
        Ok(made)
    }

    pub(super) fn range(&mut self, start: &'a Expr, end: &'a Expr, inclusive: bool) -> Made {
        let Some(ends) = self.all(&[(start, Some(Ty::Int)), (end, Some(Ty::Int))])? else { return Ok(Val::never()) };
        let first = self.value(format!("sext i64 {} to i128", ends[0].code));
        let end = self.value(format!("sext i64 {} to i128", ends[1].code));
        let end = self.value(format!("add i128 {end}, {}", i32::from(inclusive)));
        let count = self.value(format!("sub i128 {end}, {first}"));
        let some = self.value(format!("icmp sgt i128 {count}, 0"));
        let count = self.value(format!("select i1 {some}, i128 {count}, i128 0"));
        Ok(self.range_of(&first, &count, "1"))
    }

    fn range_of(&mut self, first: &str, count: &str, step: &str) -> Val {
        let mut code = "undef".to_string();
        for (i, part) in [first, count, step].into_iter().enumerate() {
            code = self.value(format!("insertvalue {RANGE} {code}, i128 {part}, {i}"));
        }
        Val::new(Ty::Range, code)
    }

    fn range_parts(&mut self, range: &Val) -> [String; 3] {
        [0, 1, 2].map(|i| self.value(format!("extractvalue {RANGE} {}, {i}", range.code)))
    }

    // ------------------------------------------------------------ Reading

    fn length(&mut self, list: &str) -> String {
        let place = self.value(format!("getelementptr {LIST}, ptr {list}, i64 0, i32 3"));
        self.value(format!("load i64, ptr {place}"))
    }

    fn element_place(&mut self, list: &str, i: &str, ty: &Ty, span: Span) -> Made<String> {
        let data = self.value(format!("getelementptr {LIST}, ptr {list}, i64 0, i32 2"));
        let data = self.value(format!("load ptr, ptr {data}"));
        let written = self.known(ty, span)?;
        Ok(self.value(format!("getelementptr {written}, ptr {data}, i64 {i}")))
    }

    /// An element that is there, without a reference of its own.
    fn element(&mut self, list: &str, i: &str, ty: &Ty, span: Span) -> Made {
        let place = self.element_place(list, i, ty, span)?;
        let code = self.value(format!("load {}, ptr {place}", self.known(ty, span)?));
        Ok(Val::new(ty.clone(), code))
    }

    fn check_index(&mut self, list: &str, i: &str, span: Span) {
        let length = self.length(list);
        let outside = self.value(format!("icmp uge i64 {i}, {length}"));
        self.crash_with(&outside, span, "there is no element \u{1}; the list has \u{2}, counted from 0", i, &length);
    }

    /// The value at an address if the condition is true, with a reference of its own, and otherwise `none`.
    pub(super) fn value_if(&mut self, condition: &str, ty: &Ty, span: Span, place: impl FnOnce(&mut Self) -> Made<String>) -> Made {
        let optional = ty.clone().optional();
        let none = self.none(&optional, span)?;
        let result = self.spill(&none, span)?;
        let (some, done) = (self.fresh("some"), self.fresh("done"));
        self.split(condition, &some, &done);
        self.label_after_jump(&some);
        let at = place(self)?;
        let value = self.load(ty.clone(), &at, span)?;
        let value = self.convert(value, &optional, span)?;
        let written = self.known(&optional, span)?;
        self.line(format!("store {written} {}, ptr {result}", value.code));
        self.label(&done);
        Ok(Val::new(optional, self.value(format!("load {written}, ptr {result}"))))
    }

    /// `a[b]`
    pub(super) fn index(&mut self, object: &'a Expr, index: &'a Expr) -> Made {
        let (value, span) = (self.link(object)?, index.span);
        if value.ty == Ty::Never {
            return Ok(value);
        }
        if let (Ty::List(_), ExprKind::Range { start, end, inclusive }) = (&value.ty, &index.kind) {
            return self.part_of_list(value, start.as_deref(), end.as_deref(), *inclusive, span);
        }
        let wanted = match &value.ty {
            Ty::List(_) => Ty::Int,
            Ty::Map(key, _) => (**key).clone(),
            _ => return refuse(span, "`[ ]` after this value"),
        };
        self.hold(&value);
        let at = self.expr(index)?;
        let at = self.convert(at, &wanted, span)?;
        self.let_go(&value);
        if at.ty == Ty::Never {
            return Ok(at);
        }
        let result = match &value.ty {
            Ty::List(element) => {
                self.check_index(&value.code, &at.code, span);
                let result = self.element(&value.code, &at.code, element, span)?;
                self.keep(&result);
                result
            }
            Ty::Map(_, held) => {
                let key = self.spill(&at, span)?;
                let found = self.value(format!("call ptr @invar_map_find(ptr {}, ptr {key})", value.code));
                let some = self.value(format!("icmp ne ptr {found}, null"));
                self.value_if(&some, held, span, |_| Ok(found))?
            }
            _ => return refuse(span, "`[ ]` after this value"),
        };
        self.drop_value(&at);
        self.drop_value(&value);
        Ok(result)
    }

    /// `items[1..<4]`
    fn part_of_list(&mut self, list: Val, start: Option<&'a Expr>, end: Option<&'a Expr>, inclusive: bool, span: Span) -> Made {
        self.hold(&list);
        let pairs: Vec<_> = start.iter().chain(&end).map(|e| (*e, Some(Ty::Int))).collect();
        let bounds = self.all(&pairs)?;
        self.let_go(&list);
        let Some(mut bounds) = bounds else { return Ok(Val::never()) };
        let length = self.length(&list.code);
        let outside = "\u{1} lies outside the list, which has \u{2}, counted from 0";
        let first = match start {
            Some(_) => {
                let first = bounds.remove(0).code;
                let wrong = self.value(format!("icmp ugt i64 {first}, {length}"));
                self.crash_with(&wrong, span, outside, &first, &length);
                first
            }
            None => "0".into(),
        };
        let last = match end {
            Some(_) => {
                let last = bounds.remove(0).code;
                let wrong = self.value(format!("icmp {} i64 {last}, {length}", if inclusive { "uge" } else { "ugt" }));
                self.crash_with(&wrong, span, outside, &last, &length);
                self.value(format!("add i64 {last}, {}", i32::from(inclusive)))
            }
            None => length,
        };
        let part = self.value(format!("call ptr @invar_part(ptr {}, i64 {first}, i64 {last})", list.code));
        self.drop_value(&list);
        Ok(Val::new(list.ty, part))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn list_pattern(&mut self, before: &'a [Pattern], rest: Option<&'a Rest>, after: &'a [Pattern], value: &Val, next: &str, held: usize, span: Span) -> Made<()> {
        let Ty::List(ty) = &value.ty else { return refuse(span, "this pattern") };
        let fixed = before.len() + after.len();
        let length = self.length(&value.code);
        let fits = self.value(format!("icmp {} i64 {length}, {fixed}", if rest.is_some() { "uge" } else { "eq" }));
        self.go_on_if(&fits, next, held)?;
        let tail = self.value(format!("sub i64 {length}, {}", after.len()));
        if let Some(Rest { name: Some(name), .. }) = rest {
            let part = self.value(format!("call ptr @invar_part(ptr {}, i64 {}, i64 {tail})", value.code, before.len()));
            self.bind(&name.text, &Val::new(value.ty.clone(), part), name.span)?;
        }
        for (i, pattern) in before.iter().enumerate() {
            let item = self.element(&value.code, &i.to_string(), ty, pattern.span)?;
            self.pattern(pattern, &item, next, held)?;
        }
        for (i, pattern) in after.iter().enumerate() {
            let i = self.value(format!("add i64 {tail}, {i}"));
            let item = self.element(&value.code, &i, ty, pattern.span)?;
            self.pattern(pattern, &item, next, held)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ Loops

    pub(super) fn for_each(&mut self, variable: bool, pattern: &'a Pattern, items: &'a Expr, body: &'a Block) -> Made<()> {
        let (span, start) = (items.span, self.body.held.len());
        let place = if variable { Some(self.find_place(items)?) } else { None };
        let mut list = match &place {
            Some(place) => {
                let list = self.read_place(place)?;
                self.keep(&list);
                list
            }
            None => self.expr(items)?,
        };
        let element = match &list.ty {
            Ty::Never => return Ok(()),
            Ty::List(element) => (**element).clone(),
            Ty::Range => Ty::Int,
            Ty::Set(element) => {
                let element = (**element).clone();
                let kind = self.shape_name(&list_of(element.clone()));
                let keys = self.value(format!("call ptr @invar_keys(ptr {}, ptr {kind})", list.code));
                self.drop_value(&list);
                list = Val::new(list_of(element.clone()), keys);
                element
            }
            Ty::Receiver(element) => {
                let element = (**element).clone();
                return self.for_received(list, &element, pattern, body, span);
            }
            _ => return refuse(span, "a loop over this"),
        };
        self.hold(&list);
        let (test, run, end, never) = (self.fresh("test"), self.fresh("run"), self.fresh("end"), self.fresh("never"));
        // Only a range can have more rounds than an `Int` can count.
        let parts = if list.ty == Ty::Range { Some(self.range_parts(&list)) } else { None };
        let wide = if parts.is_some() { "i128" } else { "i64" };
        let (next, index) = (self.place(wide), self.place(wide));
        self.line(format!("store {wide} 0, ptr {next}"));
        self.label(&test);
        let i = self.value(format!("load {wide}, ptr {next}"));
        let count = match &parts {
            Some([_, count, _]) => count.clone(),
            None => self.length(&list.code),
        };
        let more = self.value(format!("icmp slt {wide} {i}, {count}"));
        self.split(&more, &run, &end);
        self.label_after_jump(&run);
        self.line(format!("store {wide} {i}, ptr {index}"));
        let following = self.value(format!("add {wide} {i}, 1"));
        self.line(format!("store {wide} {following}, ptr {next}"));
        let item = match &parts {
            Some([first, _, step]) => {
                let far = self.value(format!("mul i128 {i}, {step}"));
                let number = self.value(format!("add i128 {first}, {far}"));
                Val::new(Ty::Int, self.value(format!("trunc i128 {number} to i64")))
            }
            None => self.element(&list.code, &i, &element, span)?,
        };
        self.scoped(|w| {
            let (held, names) = (w.body.held.len(), w.body.locals.len());
            w.check_cancelled(span)?;
            let bound = w.body.bound.len();
            // In a view, only a widget that is bound to a name changes its element.
            let outer = std::mem::replace(&mut w.variable, variable && !w.body.in_view);
            let fits = w.pattern(pattern, &item, &never, held);
            w.variable = outer;
            fits?;
            if let (Some(mut place), true) = (place.clone(), w.body.in_view) {
                let i = w.value(format!("load i64, ptr {index}"));
                place.steps.push(Step::Index(Val::new(Ty::Int, i), span));
                w.bind_places(pattern, place)?;
            } else if let Some(place) = place {
                // It is the newest, so the names still have their values when it runs.
                let names = w.body.locals[names..].to_vec();
                w.body.held.push(Held { code: String::new(), in_place: false, drop: "", back: Some(w.body.returns.len()), late: 0 });
                w.body.returns.push(Return { pattern, names, item, list: place, index, span });
            }
            w.loop_body(body, &test, &end, held)?;
            w.body.bound.truncate(bound);
            Ok(())
        })?;
        self.jump(&test);
        // The checker has seen that the pattern always fits.
        self.label_after_jump(&never);
        self.end_with("unreachable");
        self.label_after_jump(&end);
        self.leave(start)?;
        self.body.held.truncate(start);
        Ok(())
    }

    /// `for x in receiver`
    fn for_received(&mut self, end: Val, ty: &Ty, pattern: &'a Pattern, body: &'a Block, span: Span) -> Made<()> {
        let (test, run, done, never) = (self.fresh("test"), self.fresh("run"), self.fresh("end"), self.fresh("never"));
        self.hold(&end);
        self.label(&test);
        let (found, place) = self.receive(&end, ty, span)?;
        let good = self.value(format!("icmp eq i32 {found}, 0"));
        self.split(&good, &run, &done);
        self.label_after_jump(&run);
        let item = Val::new(ty.clone(), self.value(format!("load {}, ptr {place}", self.known(ty, span)?)));
        self.scoped(|w| {
            let held = w.body.held.len();
            w.hold(&item);
            w.pattern(pattern, &item, &never, held)?;
            w.loop_body(body, &test, &done, held)
        })?;
        self.jump(&test);
        self.label_after_jump(&never);
        self.end_with("unreachable");
        self.label_after_jump(&done);
        self.let_go(&end);
        self.drop_value(&end);
        Ok(())
    }

    pub(super) fn put_back(&mut self, back: usize) -> Made<()> {
        let Return { pattern, names, item, mut list, index, span } = self.body.returns[back].clone();
        let changed = self.rebuild(pattern, &item, &mut names.iter())?;
        let same = self.equal(&changed, &item, span)?;
        let (alike, differs, done) = (self.fresh("alike"), self.fresh("differs"), self.fresh("done"));
        self.split(&same, &alike, &differs);
        self.label_after_jump(&alike);
        self.drop_value(&changed);
        self.jump(&done);
        self.label_after_jump(&differs);
        let i = self.value(format!("load i64, ptr {index}"));
        list.steps.push(Step::Index(Val::new(Ty::Int, i), span));
        let (at, _) = self.walk(&list, list.steps.len())?;
        self.exchange(&at, &changed, span)?;
        self.label(&done);
        Ok(())
    }

    /// Puts a value back together from the values that its pattern's names have now.
    fn rebuild(&mut self, pattern: &'a Pattern, value: &Val, names: &mut std::slice::Iter<Local>) -> Made {
        let span = pattern.span;
        let (patterns, types) = match (&pattern.kind, &value.ty) {
            (PatternKind::Name(_) | PatternKind::Typed { .. }, _) => {
                let Some(local) = names.next() else { return refuse(span, "this pattern") };
                return self.load(local.ty.clone(), &local.place, span);
            }
            (PatternKind::Tuple(patterns), Ty::Tuple(types)) => (patterns, types.clone()),
            (PatternKind::Data { fields, .. }, Ty::Named(id)) => (fields, self.field_types(*id, 0)),
            (PatternKind::Any, _) => {
                self.keep(value);
                return Ok(value.clone());
            }
            _ => return refuse(span, "this pattern after `for var`"),
        };
        let mut parts = Vec::new();
        for (i, pattern) in patterns.iter().enumerate() {
            let part = self.field(&value.code, &types, i, span)?;
            parts.push(self.rebuild(pattern, &part, names)?);
        }
        match value.ty {
            Ty::Named(id) => self.object(id, 0, &parts, span),
            _ => self.tuple(value.ty.clone(), &parts, span),
        }
    }

    // ------------------------------------------------------------ Assignment

    /// A field of an entity, which stays held until whoever called `find_place` drops it.
    fn entity_place(&mut self, entity: Val, name: &str, span: Span) -> Made<Place> {
        self.hold(&entity);
        self.entity_place_at(&entity, name, span)
    }

    pub(super) fn entity_place_at(&mut self, entity: &Val, name: &str, span: Span) -> Made<Place> {
        let Some((i, ty)) = self.entity_field(&entity.ty, name) else { return refuse(span, "a change to this") };
        let types = self.entity_types(&entity.ty);
        let (root, offset, kind) = (self.field_place(&entity.code, &types, i, span)?, self.offset_of(&types, i)?, self.type_name(&ty));
        let save = format!("call void @invar_save_field(ptr {}, i64 {offset}, ptr {kind})", entity.code);
        Ok(Place { root, save: Some(save), origin: Some((entity.clone(), name.into())), ty, steps: Vec::new() })
    }

    /// Works out what is assigned. Keys stay held until whoever called this drops them.
    pub(super) fn find_place(&mut self, expr: &'a Expr) -> Made<Place> {
        match &expr.kind {
            ExprKind::Name(name) => match self.local(name) {
                _ if let Some(place) = self.bound_place(name) => Ok(place),
                Some((ty, root)) => Ok(Place { root, save: None, origin: None, ty, steps: Vec::new() }),
                None => {
                    let this = self.this(expr.span)?;
                    self.entity_place(this, name, expr.span)
                }
            },
            ExprKind::Member { object, name, .. } => {
                if self.is_entity_expr(object) {
                    let entity = self.link(object)?;
                    return self.entity_place(entity, &name.text, name.span);
                }
                let mut place = self.find_place(object)?;
                // Whether an element is there shows before the new value is worked out.
                let Ty::Named(id) = self.read_place(&place)?.ty else { return refuse(name.span, "a change to this") };
                let Some(i) = self.fields(id, 0).iter().position(|f| f.name == name.text) else { return refuse(name.span, "a change to this") };
                place.steps.push(Step::Field(i));
                Ok(place)
            }
            ExprKind::Index { object, index } => {
                let mut place = self.find_place(object)?;
                let wanted = match self.place_type(&place, index.span)? {
                    Ty::Map(key, _) => *key,
                    _ => Ty::Int,
                };
                let at = self.expr(index)?;
                let at = self.convert(at, &wanted, index.span)?;
                self.hold(&at);
                place.steps.push(Step::Index(at, index.span));
                Ok(place)
            }
            _ => refuse(expr.span, "a change to this"),
        }
    }

    /// The types of the fields of `data` or a tuple.
    fn part_types(&self, ty: &Ty) -> Vec<Ty> {
        match ty {
            Ty::Named(id) => self.field_types(*id, 0),
            Ty::Tuple(types) => types.clone(),
            _ => Vec::new(),
        }
    }

    fn step_type(&self, ty: &Ty, step: &Step, span: Span) -> Made<Ty> {
        Ok(match (ty, step) {
            (Ty::Named(id), Step::Field(i)) => self.fields(*id, 0)[*i].ty.clone(),
            (Ty::Tuple(types), Step::Field(i)) => types[*i].clone(),
            (Ty::List(held) | Ty::Map(_, held), Step::Index(..)) => (**held).clone(),
            _ => return refuse(span, "a change to this"),
        })
    }

    pub(super) fn place_type(&self, place: &Place, span: Span) -> Made<Ty> {
        place.steps.iter().try_fold(place.ty.clone(), |ty, step| self.step_type(&ty, step, span))
    }

    /// The value at a place, without a reference of its own.
    pub(super) fn read_place(&mut self, place: &Place) -> Made {
        let span = Span::default();
        let code = self.value(format!("load {}, ptr {}", self.known(&place.ty, span)?, place.root));
        let mut value = Val::new(place.ty.clone(), code);
        for step in &place.steps {
            let ty = self.step_type(&value.ty, step, span)?;
            value = match step {
                Step::Field(i) => {
                    let types = self.part_types(&value.ty);
                    self.field(&value.code, &types, *i, span)?
                }
                Step::Index(at, span) => {
                    let place = match value.ty {
                        Ty::Map(..) => self.find_key(&value.code, at, *span)?,
                        _ => {
                            self.check_index(&value.code, &at.code, *span);
                            self.element_place(&value.code, &at.code, &ty, *span)?
                        }
                    };
                    let code = self.value(format!("load {}, ptr {place}", self.known(&ty, *span)?));
                    Val::new(ty, code)
                }
            };
        }
        Ok(value)
    }

    fn find_key(&mut self, map: &str, key: &Val, span: Span) -> Made<String> {
        let key = self.spill(key, span)?;
        let found = self.value(format!("call ptr @invar_map_find(ptr {map}, ptr {key})"));
        let missing = self.value(format!("icmp eq ptr {found}, null"));
        self.crash_if(&missing, span, "the map has no such key");
        Ok(found)
    }

    /// The address of a part of a variable, after the first `count` steps. On the way there, whatever somebody else holds too is
    /// copied, so that only this variable changes.
    fn walk(&mut self, place: &Place, count: usize) -> Made<(String, Ty)> {
        if let Some(save) = &place.save {
            self.line(save);
        }
        let (mut at, mut ty) = (place.root.clone(), place.ty.clone());
        for step in &place.steps[..count] {
            let span = if let Step::Index(_, span) = step { *span } else { Span::default() };
            let next = self.step_type(&ty, step, span)?;
            at = match (step, &ty) {
                (Step::Field(i), _) => {
                    let object = self.own(&at, "object");
                    let types = self.part_types(&ty);
                    self.field_place(&object, &types, *i, span)?
                }
                (Step::Index(key, _), Ty::Map(..)) => {
                    let map = self.own(&at, "map");
                    self.find_key(&map, key, span)?
                }
                (Step::Index(i, _), _) => {
                    let list = self.value(format!("load ptr, ptr {at}"));
                    self.check_index(&list, &i.code, span);
                    let list = self.own(&at, "list");
                    self.element_place(&list, &i.code, &next, span)?
                }
            };
            ty = next;
        }
        Ok((at, ty))
    }

    /// Makes sure that nobody else holds the object at an address.
    fn own(&mut self, at: &str, what: &str) -> String {
        let old = self.value(format!("load ptr, ptr {at}"));
        let own = self.value(format!("call ptr @invar_unique_{what}(ptr {old})"));
        self.line(format!("store ptr {own}, ptr {at}"));
        own
    }

    /// Puts a value at an address and drops the one that was there.
    fn exchange(&mut self, at: &str, value: &Val, span: Span) -> Made<()> {
        let ty = self.known(&value.ty, span)?;
        let old = self.value(format!("load {ty}, ptr {at}"));
        self.line(format!("store {ty} {}, ptr {at}", value.code));
        self.drop_value(&Val::new(value.ty.clone(), old));
        Ok(())
    }

    pub(super) fn assign(&mut self, place: &'a Expr, op: AssignOp, value: &'a Expr, span: Span) -> Made<()> {
        if matches!(&place.kind, ExprKind::Name(name) if name == "_") {
            let value = self.expr(value)?;
            self.drop_value(&value);
            return Ok(());
        }
        let held = self.body.held.len();
        let place = self.find_place(place)?;
        // The value comes first, so that `total += f()` sees what `f` did to `total`.
        let new = self.expr(value)?;
        if new.ty != Ty::Never {
            self.put(&place, op, new, span)?;
        }
        self.leave(held)?;
        self.body.held.truncate(held);
        Ok(())
    }

    pub(super) fn put(&mut self, place: &Place, op: AssignOp, new: Val, span: Span) -> Made<()> {
        let op = match op {
            AssignOp::Set => None,
            AssignOp::Add => Some(BinaryOp::Add),
            AssignOp::Sub => Some(BinaryOp::Sub),
            AssignOp::Mul => Some(BinaryOp::Mul),
            AssignOp::Div => Some(BinaryOp::Div),
        };
        let wanted = self.place_type(place, span)?;
        // A key that is not in the map yet can be assigned.
        if let (Some(Step::Index(key, key_span)), None) = (place.steps.last(), op) {
            let (map, ty) = self.walk(place, place.steps.len() - 1)?;
            if let Ty::Map(..) = ty {
                let map = self.own(&map, "map");
                let new = self.convert(new, &wanted, span)?;
                self.keep(key);
                let (key, value) = (self.spill(key, *key_span)?, self.spill(&new, span)?);
                self.line(format!("call void @invar_map_set(ptr {map}, ptr {key}, ptr {value})"));
                return Ok(());
            }
        }
        let (at, _) = self.walk(place, place.steps.len())?;
        let Some(op) = op else {
            let new = self.convert(new, &wanted, span)?;
            return self.exchange(&at, &new, span);
        };
        let written = self.known(&wanted, span)?;
        // The old value moves into the calculation, so a list that nobody else holds grows in place.
        let old = Val::new(wanted.clone(), self.value(format!("load {written}, ptr {at}")));
        let old = self.unwrap(&old, span)?;
        let new = self.arithmetic(op, &old, &new, span)?;
        let new = self.convert(new, &wanted, span)?;
        self.line(format!("store {written} {}, ptr {at}", new.code));
        Ok(())
    }

    // ------------------------------------------------------------ The library

    /// Runs code for each element of a list that is held elsewhere. The code gets the element without a reference, and where to
    /// jump to stop.
    fn each(&mut self, list: &Val, span: Span, work: impl FnOnce(&mut Self, &Val, &str, &str) -> Made<()>) -> Made<()> {
        let Ty::List(ty) = &list.ty else { return refuse(span, "this") };
        let (test, run, end) = (self.fresh("test"), self.fresh("run"), self.fresh("end"));
        let next = self.place("i64");
        self.line(format!("store i64 0, ptr {next}"));
        self.label(&test);
        let i = self.value(format!("load i64, ptr {next}"));
        let length = self.length(&list.code);
        let more = self.value(format!("icmp ult i64 {i}, {length}"));
        self.split(&more, &run, &end);
        self.label_after_jump(&run);
        let following = self.value(format!("add i64 {i}, 1"));
        self.line(format!("store i64 {following}, ptr {next}"));
        let item = self.element(&list.code, &i, ty, span)?;
        work(self, &item, &i, &end)?;
        self.jump(&test);
        self.label_after_jump(&end);
        Ok(())
    }

    /// Calls a closure with an element.
    fn ask(&mut self, function: &Val, item: &Val, span: Span) -> Made {
        self.keep(item);
        self.call_function(function, std::slice::from_ref(item), span)
    }

    /// A function of a list, map, set or range, or one of a text that gives a list. Takes everything over.
    pub(super) fn collection_call(&mut self, value: Val, name: &str, args: Vec<Val>, span: Span) -> Made {
        match &value.ty {
            Ty::List(element) => {
                let element = (**element).clone();
                self.list_call(value, &element, name, args, span)
            }
            Ty::Map(..) | Ty::Set(_) => self.map_call(value, name, args, span),
            Ty::Range => {
                let [first, count, step] = self.range_parts(&value);
                if name == "reverse" {
                    let some = self.value(format!("icmp sgt i128 {count}, 0"));
                    let last = self.value(format!("sub i128 {count}, 1"));
                    let last = self.value(format!("select i1 {some}, i128 {last}, i128 0"));
                    let far = self.value(format!("mul i128 {last}, {step}"));
                    let first = self.value(format!("add i128 {first}, {far}"));
                    let step = self.value(format!("sub i128 0, {step}"));
                    return Ok(self.range_of(&first, &count, &step));
                }
                let by = &args[0].code;
                let wrong = self.value(format!("icmp slt i64 {by}, 1"));
                self.crash_with(&wrong, span, "`step` needs a number of 1 or more, and this is \u{1}", by, "0");
                let by = self.value(format!("sext i64 {by} to i128"));
                let more = self.value(format!("add i128 {count}, {by}"));
                let more = self.value(format!("sub i128 {more}, 1"));
                let count = self.value(format!("sdiv i128 {more}, {by}"));
                let several = self.value(format!("icmp sgt i128 {count}, 1"));
                let far = self.value(format!("mul i128 {step}, {by}"));
                let step = self.value(format!("select i1 {several}, i128 {far}, i128 1"));
                Ok(self.range_of(&first, &count, &step))
            }
            _ => {
                let ty = list_of(Ty::Str);
                let kind = self.shape_name(&ty);
                if name == "split" {
                    let empty = self.value(format!("call zeroext i1 @invar_is_empty(ptr {})", args[0].code));
                    self.crash_if(&empty, span, "`split` cannot look for empty text");
                }
                let list = std::iter::once(&value).chain(&args).map(|v| format!("ptr {}, ", v.code)).collect::<String>();
                let parts = self.value(format!("call ptr @invar_{name}({list}ptr {kind})"));
                self.drop_all(&value, &args);
                Ok(Val::new(ty, parts))
            }
        }
    }

    fn drop_all(&mut self, value: &Val, args: &[Val]) {
        self.drop_value(value);
        for arg in args {
            self.drop_value(arg);
        }
    }

    fn map_call(&mut self, map: Val, name: &str, args: Vec<Val>, span: Span) -> Made {
        let code = map.code.clone();
        let (key, held) = match &map.ty {
            Ty::Map(key, held) => ((**key).clone(), (**held).clone()),
            Ty::Set(key) => ((**key).clone(), Ty::Void),
            _ => return refuse(span, "this"),
        };
        let list = |w: &mut Self, what: &str, ty: &Ty| {
            let ty = list_of(ty.clone());
            let kind = w.shape_name(&ty);
            Val::new(ty, w.value(format!("call ptr @invar_{what}(ptr {code}, ptr {kind})")))
        };
        let result = match name {
            "length" => Val::new(Ty::Int, self.value(format!("call i64 @invar_map_length(ptr {code})"))),
            "is_empty" => {
                let length = self.value(format!("call i64 @invar_map_length(ptr {code})"));
                Val::new(Ty::Bool, self.value(format!("icmp eq i64 {length}, 0")))
            }
            "contains_key" | "contains" => {
                let at = self.spill(&args[0], span)?;
                let found = self.value(format!("call ptr @invar_map_find(ptr {code}, ptr {at})"));
                Val::new(Ty::Bool, self.value(format!("icmp ne ptr {found}, null")))
            }
            "keys" | "to_list" => list(self, "keys", &key),
            "values" => list(self, "values", &held),
            "entries" => {
                let (keys, values) = (list(self, "keys", &key), list(self, "values", &held));
                let entry = Ty::Entry(Box::new(key), Box::new(held.clone()));
                let all = self.empty(&list_of(entry.clone()), span)?;
                self.each(&keys, span, |w, key, i, _| {
                    let value = w.element(&values.code, i, &held, span)?;
                    w.keep(key);
                    w.keep(&value);
                    let made = w.tuple(entry, &[key.clone(), value], span)?;
                    w.push(&all, &made, span)
                })?;
                self.drop_value(&keys);
                self.drop_value(&values);
                all
            }
            "remove" => {
                let at = self.spill(&args[0], span)?;
                let result = self.value(format!("call ptr @invar_map_remove(ptr {code}, ptr {at})"));
                self.drop_value(&args[0]);
                return Ok(Val::new(map.ty, result));
            }
            "intersect" => {
                let result = self.value(format!("call ptr @invar_set_filter(ptr {code}, ptr {}, i1 zeroext true)", args[0].code));
                return Ok(Val::new(map.ty, result));
            }
            "is_subset_of" => Val::new(Ty::Bool, self.value(format!("call zeroext i1 @invar_is_subset(ptr {code}, ptr {})", args[0].code))),
            _ => return refuse(span, &format!("`{name}`")),
        };
        self.drop_all(&map, &args);
        Ok(result)
    }

    fn list_call(&mut self, list: Val, ty: &Ty, name: &str, args: Vec<Val>, span: Span) -> Made {
        let code = list.code.clone();
        let first = args.first().map(|a| a.code.clone()).unwrap_or_default();
        // These take the list over.
        match name {
            "reverse" => return Ok(Val::new(list.ty, self.value(format!("call ptr @invar_reverse(ptr {code})")))),
            "remove_at" => {
                self.check_index(&code, &first, span);
                return Ok(Val::new(list.ty, self.value(format!("call ptr @invar_remove_at(ptr {code}, i64 {first})"))));
            }
            _ => {}
        }
        let held = self.body.held.len();
        self.hold(&list);
        for arg in &args {
            // What `fold` starts with moves into the calculation.
            if !(name == "fold" && std::ptr::eq(arg, &args[0])) {
                self.hold(arg);
            }
        }
        let result = match name {
            "length" => Val::new(Ty::Int, self.length(&code)),
            "is_empty" => {
                let length = self.length(&code);
                Val::new(Ty::Bool, self.value(format!("icmp eq i64 {length}, 0")))
            }
            "first" | "last" | "get" => {
                let length = self.length(&code);
                let i = match name {
                    "first" => "0".into(),
                    "last" => self.value(format!("sub i64 {length}, 1")),
                    _ => first,
                };
                // As a number without a sign, one below zero is very large.
                let there = self.value(format!("icmp ult i64 {i}, {length}"));
                self.value_if(&there, ty, span, |w| w.element_place(&code, &i, ty, span))?
            }
            "contains" => {
                let at = self.spill(&args[0], span)?;
                Val::new(Ty::Bool, self.value(format!("call zeroext i1 @invar_list_contains(ptr {code}, ptr {at})")))
            }
            "take" | "drop" => {
                let wrong = self.value(format!("icmp slt i64 {first}, 0"));
                self.crash_with(&wrong, span, &format!("`{name}` needs a count of 0 or more, and this is \u{1}"), &first, "0");
                let (start, end) = if name == "take" { ("0", first.as_str()) } else { (first.as_str(), "-1") };
                Val::new(list.ty.clone(), self.value(format!("call ptr @invar_part(ptr {code}, i64 {start}, i64 {end})")))
            }
            "to_set" => {
                let ty = Ty::Set(Box::new(ty.clone()));
                let kind = self.shape_name(&ty);
                Val::new(ty, self.value(format!("call ptr @invar_to_set(ptr {code}, ptr {kind})")))
            }
            "join" => Val::new(Ty::Str, self.value(format!("call ptr @invar_join_list(ptr {code}, ptr {first})"))),
            "sum" => {
                let zero = Val::new(ty.clone(), match ty {
                    Ty::Float => float(0.0),
                    Ty::Decimal => "zeroinitializer".into(),
                    _ => "0".into(),
                });
                let total = self.spill(&zero, span)?;
                let written = self.known(ty, span)?;
                self.each(&list, span, |w, item, _, _| {
                    let now = Val::new(ty.clone(), w.value(format!("load {written}, ptr {total}")));
                    let sum = w.arithmetic(BinaryOp::Add, &now, item, span)?;
                    w.line(format!("store {written} {}, ptr {total}", sum.code));
                    Ok(())
                })?;
                Val::new(ty.clone(), self.value(format!("load {written}, ptr {total}")))
            }
            "enumerate" | "zip" => {
                let other = args.first();
                let pair = match other.map(|o| &o.ty) {
                    Some(Ty::List(second)) => vec![ty.clone(), (**second).clone()],
                    _ => vec![Ty::Int, ty.clone()],
                };
                let tuple = Ty::Tuple(pair.clone());
                let all = self.empty(&list_of(tuple.clone()), span)?;
                self.each(&list, span, |w, item, i, done| {
                    let parts = match other {
                        Some(other) => {
                            let length = w.length(&other.code);
                            let more = w.value(format!("icmp ult i64 {i}, {length}"));
                            let go_on = w.fresh("both");
                            w.split(&more, &go_on, done);
                            w.label_after_jump(&go_on);
                            let second = w.element(&other.code, i, &pair[1], span)?;
                            [item.clone(), second]
                        }
                        None => [Val::new(Ty::Int, i), item.clone()],
                    };
                    parts.iter().for_each(|part| w.keep(part));
                    let made = w.tuple(tuple, &parts, span)?;
                    w.push(&all, &made, span)
                })?;
                all
            }
            _ => self.list_with(&list, ty, name, &args, span)?,
        };
        self.body.held.truncate(held);
        self.drop_value(&list);
        for arg in &args {
            if !(name == "fold" && std::ptr::eq(arg, &args[0])) {
                self.drop_value(arg);
            }
        }
        Ok(result)
    }

    /// A function of a list that gets a closure, both of which are held.
    fn list_with(&mut self, list: &Val, ty: &Ty, name: &str, args: &[Val], span: Span) -> Made {
        let Some(function) = args.last().filter(|f| matches!(f.ty, Ty::Func { .. })) else { return refuse(span, &format!("`{name}`")) };
        let Ty::Func { params, result: given, .. } = &function.ty else { return refuse(span, &format!("`{name}`")) };
        let given = (**given).clone();
        if given == Ty::Never {
            return refuse(span, "a closure that never gives a value");
        }
        Ok(match name {
            "map" | "flat_map" | "filter" => {
                let wanted = if name == "map" { list_of(given) } else if name == "filter" { list.ty.clone() } else { given };
                let all = self.empty(&wanted, span)?;
                self.hold(&all);
                self.each(list, span, |w, item, _, _| {
                    let value = w.ask(function, item, span)?;
                    match name {
                        "map" => w.push(&all, &value, span)?,
                        // Nobody else holds the first list, so it stays the same object.
                        "flat_map" => w.line(format!("call ptr @invar_joined(ptr {}, ptr {})", all.code, value.code)),
                        _ => w.push_if(&value.code, &[&all], item, span)?,
                    }
                    Ok(())
                })?;
                self.let_go(&all);
                all
            }
            "partition" => {
                let (yes, no) = (self.empty(&list.ty, span)?, self.empty(&list.ty, span)?);
                self.hold(&yes);
                self.hold(&no);
                self.each(list, span, |w, item, _, _| {
                    let value = w.ask(function, item, span)?;
                    w.push_if(&value.code, &[&yes, &no], item, span)
                })?;
                self.let_go(&no);
                self.let_go(&yes);
                self.tuple(Ty::Tuple(vec![list.ty.clone(), list.ty.clone()]), &[yes, no], span)?
            }
            "any" | "all" | "count" => {
                let counts = name == "count";
                let (ty, start) = if counts { (Ty::Int, "0") } else { (Ty::Bool, if name == "any" { "false" } else { "true" }) };
                let (result, written) = (self.spill(&Val::new(ty.clone(), start), span)?, self.known(&ty, span)?);
                self.each(list, span, |w, item, _, done| {
                    let value = w.ask(function, item, span)?.code;
                    if counts {
                        let (now, one) = (w.value(format!("load i64, ptr {result}")), w.value(format!("zext i1 {value} to i64")));
                        let sum = w.value(format!("add i64 {now}, {one}"));
                        w.line(format!("store i64 {sum}, ptr {result}"));
                        return Ok(());
                    }
                    w.line(format!("store i1 {value}, ptr {result}"));
                    let go_on = w.fresh("more");
                    if name == "any" { w.split(&value, done, &go_on) } else { w.split(&value, &go_on, done) }
                    w.label_after_jump(&go_on);
                    Ok(())
                })?;
                Val::new(ty, self.value(format!("load {written}, ptr {result}")))
            }
            "find" => {
                let optional = ty.clone().optional();
                let none = self.none(&optional, span)?;
                let (result, written) = (self.spill(&none, span)?, self.known(&optional, span)?);
                self.each(list, span, |w, item, _, done| {
                    let value = w.ask(function, item, span)?;
                    let (found, go_on) = (w.fresh("found"), w.fresh("more"));
                    w.split(&value.code, &found, &go_on);
                    w.label_after_jump(&found);
                    w.keep(item);
                    let item = w.convert(item.clone(), &optional, span)?;
                    w.line(format!("store {written} {}, ptr {result}", item.code));
                    w.jump(done);
                    w.label_after_jump(&go_on);
                    Ok(())
                })?;
                Val::new(optional, self.value(format!("load {written}, ptr {result}")))
            }
            "min_by" | "max_by" => {
                // The place of the best one so far, or -1, and its key.
                let (best, written) = (self.place("i64"), self.known(&given, span)?);
                self.line(format!("store i64 -1, ptr {best}"));
                let key = self.place(&written);
                self.line(format!("store {written} zeroinitializer, ptr {key}"));
                self.hold_place(&given, &key);
                self.each(list, span, |w, item, i, _| {
                    let value = w.ask(function, item, span)?;
                    let (check, better, worse, done) = (w.fresh("check"), w.fresh("better"), w.fresh("worse"), w.fresh("done"));
                    let now = w.value(format!("load i64, ptr {best}"));
                    let first = w.value(format!("icmp slt i64 {now}, 0"));
                    w.split(&first, &better, &check);
                    w.label_after_jump(&check);
                    let old = Val::new(given.clone(), w.value(format!("load {written}, ptr {key}")));
                    let Some(order) = w.order(&value, &old, span)? else { return refuse(span, "this order") };
                    let wins = w.value(format!("icmp {} i32 {order}, 0", if name == "min_by" { "slt" } else { "sgt" }));
                    w.split(&wins, &better, &worse);
                    w.label_after_jump(&better);
                    w.exchange(&key, &value, span)?;
                    w.line(format!("store i64 {i}, ptr {best}"));
                    w.jump(&done);
                    w.label_after_jump(&worse);
                    w.drop_value(&value);
                    w.label(&done);
                    Ok(())
                })?;
                if let Some(drop) = self.dropper(&given) {
                    self.body.held.pop();
                    let key = self.value(format!("load ptr, ptr {key}"));
                    self.line(format!("call void @{drop}(ptr {key})"));
                }
                let best = self.value(format!("load i64, ptr {best}"));
                let some = self.value(format!("icmp sge i64 {best}, 0"));
                self.value_if(&some, ty, span, |w| w.element_place(&list.code, &best, ty, span))?
            }
            "sort_by" => {
                let keys = self.empty(&list_of(given), span)?;
                self.hold(&keys);
                self.each(list, span, |w, item, _, _| {
                    let key = w.ask(function, item, span)?;
                    w.push(&keys, &key, span)
                })?;
                self.let_go(&keys);
                let sorted = self.value(format!("call ptr @invar_sorted(ptr {}, ptr {})", list.code, keys.code));
                self.drop_value(&keys);
                Val::new(list.ty.clone(), sorted)
            }
            "group_by" => {
                let groups = self.empty(&Ty::Map(Box::new(given), Box::new(list.ty.clone())), span)?;
                self.hold(&groups);
                self.each(list, span, |w, item, _, _| {
                    let key = w.ask(function, item, span)?;
                    let at = w.spill(&key, span)?;
                    let found = w.value(format!("call ptr @invar_map_find(ptr {}, ptr {at})", groups.code));
                    let (old, new, done) = (w.fresh("old"), w.fresh("new"), w.fresh("done"));
                    let missing = w.value(format!("icmp eq ptr {found}, null"));
                    w.keep(item);
                    w.split(&missing, &new, &old);
                    w.label_after_jump(&old);
                    let group = Val::new(list.ty.clone(), w.value(format!("load ptr, ptr {found}")));
                    w.push(&group, item, span)?;
                    w.drop_value(&key);
                    w.jump(&done);
                    w.label_after_jump(&new);
                    let group = w.empty(&list.ty, span)?;
                    w.push(&group, item, span)?;
                    let group = w.spill(&group, span)?;
                    w.line(format!("call void @invar_map_set(ptr {}, ptr {at}, ptr {group})", groups.code));
                    w.label(&done);
                    Ok(())
                })?;
                self.let_go(&groups);
                groups
            }
            "fold" => {
                let wanted = params[0].clone();
                let start = self.convert(args[0].clone(), &wanted, span)?;
                let (now, written) = (self.spill(&start, span)?, self.known(&wanted, span)?);
                self.hold_place(&wanted, &now);
                self.each(list, span, |w, item, _, _| {
                    let value = Val::new(wanted.clone(), w.value(format!("load {written}, ptr {now}")));
                    if written == "ptr" {
                        // The closure takes it over, also if it fails.
                        w.line(format!("store ptr null, ptr {now}"));
                    }
                    w.keep(item);
                    let value = w.call_function(function, &[value, item.clone()], span)?;
                    let value = w.convert(value, &wanted, span)?;
                    w.line(format!("store {written} {}, ptr {now}", value.code));
                    Ok(())
                })?;
                if self.dropper(&wanted).is_some() {
                    self.body.held.pop();
                }
                Val::new(wanted, self.value(format!("load {written}, ptr {now}")))
            }
            _ => return refuse(span, &format!("`{name}`")),
        })
    }

    /// Adds an element to the first list if the condition is true, and otherwise to the second, if there is one.
    fn push_if(&mut self, condition: &str, lists: &[&Val], item: &Val, span: Span) -> Made<()> {
        let (yes, no, done) = (self.fresh("yes"), self.fresh("no"), self.fresh("done"));
        self.split(condition, &yes, &no);
        for (label, list) in [&yes, &no].into_iter().zip([lists.first(), lists.get(1)]) {
            self.label_after_jump(label);
            if let Some(list) = list {
                self.keep(item);
                self.push(list, item, span)?;
            }
            self.jump(&done);
        }
        self.label_after_jump(&done);
        Ok(())
    }
}
