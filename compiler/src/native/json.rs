//! `json.encode` and `json.decode`. For each type there is a function that writes its values and one that reads them. The
//! runtime has the parts.
//!
//! Values in a store's file have functions of their own, called `put` and `take`. There, an entity is its `id`, and values can be
//! nested deeper.

use super::*;

impl<'a> Writer<'a> {
    pub(super) fn json(&mut self, name: &'a Name, args: Option<&'a [Arg]>, span: Span) -> Made {
        let (Some(args), "encode" | "decode") = (args, name.text.as_str()) else { return refuse(span, "this function as a value") };
        if name.text == "encode" {
            let Some(values) = self.args(args, &[Slot { name: "value", ty: None, default: None }], None, span)? else { return Ok(Val::never()) };
            let value = &values[0];
            let (write, at) = (self.json_name("write", &value.ty, span)?, self.spill(value, span)?);
            let out = self.value("call ptr @invar_json_start()");
            let done = self.value(format!("call zeroext i1 {write}(ptr {at}, ptr {out})"));
            let wrong = self.value(format!("xor i1 {done}, true"));
            self.crash_if(&wrong, span, "a number that is not finite cannot be written as JSON");
            self.drop_value(value);
            return Ok(Val::new(Ty::Str, self.value(format!("call ptr @invar_json_finish(ptr {out})"))));
        }
        let Some(ty) = self.note(name.span).filter(|ty| !ty.is_unknown()) else { return refuse(span, "this `json.decode`") };
        let Some(values) = self.args(args, &[Slot { name: "text", ty: Some(Ty::Str), default: None }], None, span)? else { return Ok(Val::never()) };
        let Some(error) = self.program.type_names.get("JsonError").copied().flatten() else { return refuse(span, "`JsonError`") };
        let (read, written) = (self.json_name("read", &ty, span)?, self.known(&ty, span)?);
        let (why, out) = (self.place("ptr"), self.place(&written));
        let json = self.value(format!("call ptr @invar_json_parse(ptr {}, ptr {why})", values[0].code));
        self.drop_value(&values[0]);
        let (good, failed, fine) = (self.fresh("good"), self.fresh("failed"), self.fresh("fine"));
        let bad = self.value(format!("icmp eq ptr {json}, null"));
        self.split(&bad, &failed, &good);
        self.label_after_jump(&good);
        let problem = self.value(format!("call ptr {read}(ptr {json}, ptr {out})"));
        self.line(format!("call void @invar_json_free(ptr {json})"));
        self.line(format!("store ptr {problem}, ptr {why}"));
        let none = self.value(format!("icmp eq ptr {problem}, null"));
        self.split(&none, &fine, &failed);
        self.label_after_jump(&failed);
        let why = self.value(format!("load ptr, ptr {why}"));
        let error = self.object(error, 0, &[Val::new(Ty::Str, why)], span)?;
        self.raise(&error.code, span)?;
        self.label_after_jump(&fine);
        Ok(Val::new(ty, self.value(format!("load {written}, ptr {out}"))))
    }

    /// The name of the function that writes or reads values of a type.
    pub(super) fn json_name(&mut self, what: &str, ty: &Ty, span: Span) -> Made<String> {
        self.known(ty, span)?;
        let name = format!("@j{}.{what}", self.type_number(ty));
        if self.wanted.insert(name.clone()) {
            self.jobs.push(if matches!(what, "write" | "put") { Job::Write(ty.clone(), name.clone()) } else { Job::Read(ty.clone(), name.clone()) });
        }
        Ok(name)
    }

    // ------------------------------------------------------------ Writing

    fn json_add(&mut self, text: &str) {
        let text = self.text(text);
        self.line(format!("call void @invar_json_add(ptr %out, ptr {text})"));
    }

    /// Writes a value, or returns that this failed.
    fn json_put(&mut self, value: &Val) -> Made<()> {
        let span = Span::default();
        let (write, at) = (self.json_name(self.json_writes, &value.ty, span)?, self.spill(value, span)?);
        self.json_done(&format!("call zeroext i1 {write}(ptr {at}, ptr %out)"));
        Ok(())
    }

    fn json_done(&mut self, call: &str) {
        let (good, bad) = (self.fresh("good"), self.fresh("bad"));
        let done = self.value(call);
        self.split(&done, &good, &bad);
        self.label_after_jump(&bad);
        self.end_with("ret i1 false");
        self.label_after_jump(&good);
    }

    fn json_fields(&mut self, object: &str, id: usize, variant: usize) -> Made<()> {
        let types = self.field_types(id, variant);
        for (i, field) in self.fields(id, variant).iter().enumerate() {
            self.json_add(&format!("{}{}:", if i == 0 { "{" } else { "," }, crate::json_text::quote(&field.name)));
            let value = self.field(object, &types, i, Span::default())?;
            self.json_put(&value)?;
        }
        self.json_add(if types.is_empty() { "{}" } else { "}" });
        Ok(())
    }

    pub(super) fn json_writer(&mut self, ty: &Ty, name: &str) -> Made<()> {
        let span = Span::default();
        let written = self.known(ty, span)?;
        let stored = name.ends_with(".put");
        self.json_writes = if stored { "put" } else { "write" };
        // An optional value is not a level of its own.
        let counts = stored && !ty.is_optional();
        if counts {
            self.json_done("call zeroext i1 @invar_json_enter()");
        }
        let value = Val::new(ty.clone(), self.value(format!("load {written}, ptr %at")));
        let code = &value.code;
        match ty {
            Ty::Int | Ty::Sized(_) | Ty::Bool => {
                let text = self.show(value, false, span)?;
                self.line(format!("call void @invar_json_add(ptr %out, ptr {})", text.code));
                self.drop_value(&text);
            }
            Ty::Str => self.line(format!("call void @invar_json_quote(ptr %out, ptr {code})")),
            Ty::Char => self.line(format!("call void @invar_json_char(ptr %out, i32 {code})")),
            Ty::Date => self.line(format!("call void @invar_json_date(ptr %out, i64 {code})")),
            Ty::Decimal => self.line("call void @invar_json_decimal(ptr %out, ptr %at)"),
            Ty::Float if stored => self.line(format!("call void @invar_json_any_float(ptr %out, double {code})")),
            Ty::Id(_) if stored => {
                let text = self.show(value, false, span)?;
                self.line(format!("call void @invar_json_add(ptr %out, ptr {})", text.code));
                self.drop_value(&text);
            }
            Ty::Named(_) if stored && self.entity(ty).is_some() => {
                let id = self.field(code, &entities::START, 0, span)?;
                let text = self.show(id, false, span)?;
                self.line(format!("call void @invar_json_add(ptr %out, ptr {})", text.code));
                self.drop_value(&text);
            }
            Ty::Float => self.json_done(&format!("call zeroext i1 @invar_json_float(ptr %out, double {code})")),
            Ty::Optional(_) => {
                let (some, none, done) = (self.fresh("some"), self.fresh("none"), self.fresh("done"));
                let present = self.is_present(&value, span)?;
                self.split(&present, &some, &none);
                self.label_after_jump(&none);
                self.json_add("null");
                self.jump(&done);
                self.label_after_jump(&some);
                let inner = self.unwrap(&value, span)?;
                self.json_put(&inner)?;
                self.label(&done);
            }
            Ty::List(element) | Ty::Set(element) => {
                let write = self.json_name(self.json_writes, element, span)?;
                let what = if matches!(ty, Ty::List(_)) { "list" } else { "set" };
                self.json_done(&format!("call zeroext i1 @invar_json_{what}(ptr %out, ptr {code}, ptr {write})"));
            }
            Ty::Map(key, held) => {
                let (first, second) = (self.json_name(self.json_writes, key, span)?, self.json_name(self.json_writes, held, span)?);
                self.json_done(&format!("call zeroext i1 @invar_json_map(ptr %out, ptr {code}, ptr {first}, ptr {second}, i1 zeroext {})", **key == Ty::Str));
            }
            Ty::Tuple(_) | Ty::Entry(..) => {
                let types = match ty {
                    Ty::Tuple(types) => types.clone(),
                    Ty::Entry(key, held) => vec![(**key).clone(), (**held).clone()],
                    _ => Vec::new(),
                };
                for i in 0..types.len() {
                    self.json_add(if i == 0 { "[" } else { "," });
                    let part = self.field(code, &types, i, span)?;
                    self.json_put(&part)?;
                }
                self.json_add("]");
            }
            Ty::Named(id) => match &self.program.types[*id].kind {
                TypeKindInfo::Distinct(inner) => self.json_put(&Val::new(inner.clone(), code.as_str()))?,
                TypeKindInfo::Data(_) => self.json_fields(code, *id, 0)?,
                TypeKindInfo::Enum(all) => {
                    let (found, done) = (self.kind_of(&value), self.fresh("done"));
                    for (i, (title, fields)) in all.iter().enumerate() {
                        let (kind, same, other) = (self.kind_name(*id, i), self.fresh("same"), self.fresh("other"));
                        let fits = self.value(format!("icmp eq ptr {found}, {kind}"));
                        self.split(&fits, &same, &other);
                        self.label_after_jump(&same);
                        let title = crate::json_text::quote(title);
                        if fields.is_empty() {
                            self.json_add(&title);
                        } else {
                            self.json_add(&format!("{{{title}:"));
                            self.json_fields(code, *id, i)?;
                            self.json_add("}");
                        }
                        self.jump(&done);
                        self.label_after_jump(&other);
                    }
                    self.end_with("unreachable");
                    self.label_after_jump(&done);
                }
                _ => return refuse(span, "JSON for a value of this type"),
            },
            _ => return refuse(span, "JSON for a value of this type"),
        }
        if counts {
            self.line("call void @invar_json_leave()");
        }
        self.end_with("ret i1 true");
        self.finish(&format!("zeroext i1 {name}(ptr %at, ptr %out)"));
        Ok(())
    }

    // ------------------------------------------------------------ Reading

    /// Returns with what is wrong, if anything is. `inside` is the field that it is in.
    fn json_check(&mut self, problem: &str, inside: Option<&str>) -> Made<()> {
        let (good, bad) = (self.fresh("good"), self.fresh("bad"));
        let none = self.value(format!("icmp eq ptr {problem}, null"));
        self.split(&none, &good, &bad);
        self.label_after_jump(&bad);
        self.leave(0)?;
        let problem = match inside {
            Some(name) => {
                let name = self.text(name);
                self.value(format!("call ptr @invar_json_inside(ptr {name}, ptr {problem})"))
            }
            None => problem.to_string(),
        };
        self.end_with(&format!("ret ptr {problem}"));
        self.label_after_jump(&good);
        Ok(())
    }

    /// Reads a value, which is held until the function returns.
    fn json_get(&mut self, json: &str, ty: &Ty, inside: Option<&str>) -> Made {
        let span = Span::default();
        let (read, written) = (self.json_name(self.json_reads, ty, span)?, self.known(ty, span)?);
        let out = self.place(&written);
        let problem = self.value(format!("call ptr {read}(ptr {json}, ptr {out})"));
        self.json_check(&problem, inside)?;
        let value = Val::new(ty.clone(), self.value(format!("load {written}, ptr {out}")));
        self.hold(&value);
        Ok(value)
    }

    /// Returns that something else was expected.
    fn json_wrong(&mut self, json: &str, what: &str) {
        let what = self.text(what);
        let problem = self.value(format!("call ptr @invar_json_wrong(ptr {json}, ptr {what})"));
        self.end_with(&format!("ret ptr {problem}"));
    }

    fn json_object(&mut self, json: &str, id: usize, variant: usize) -> Made {
        let span = Span::default();
        let held = self.body.held.len();
        let mut values = Vec::new();
        for (slot, field) in self.slots(id, variant).into_iter().zip(self.fields(id, variant)) {
            let (ty, written) = (&field.ty, self.known(&field.ty, span)?);
            let (there, missing, done, place) = (self.fresh("there"), self.fresh("missing"), self.fresh("done"), self.place(&written));
            let name = self.text(&field.name);
            let found = self.value(format!("call ptr @invar_json_field(ptr {json}, ptr {name})"));
            let absent = self.value(format!("icmp eq ptr {found}, null"));
            self.split(&absent, &missing, &there);
            self.label_after_jump(&there);
            let value = self.json_get(&found, ty, Some(&field.name))?;
            self.let_go(&value);
            self.line(format!("store {written} {}, ptr {place}", value.code));
            self.jump(&done);
            self.label_after_jump(&missing);
            let value = match slot.default {
                Some(default) => {
                    let value = self.expr(default)?;
                    Some(self.convert(value, ty, default.span)?)
                }
                None if ty.is_optional() => Some(self.none(ty, span)?),
                None => None,
            };
            match value {
                Some(value) => {
                    self.line(format!("store {written} {}, ptr {place}", value.code));
                    self.jump(&done);
                }
                None => {
                    let problem = self.text(&format!("`{}` is missing", field.name));
                    self.leave(0)?;
                    self.end_with(&format!("ret ptr {problem}"));
                }
            }
            self.label_after_jump(&done);
            let value = Val::new(ty.clone(), self.value(format!("load {written}, ptr {place}")));
            self.hold(&value);
            values.push(value);
        }
        self.body.held.truncate(held);
        self.object(id, variant, &values, span)
    }

    pub(super) fn json_reader(&mut self, ty: &Ty, name: &str) -> Made<()> {
        let span = Span::default();
        let written = self.known(ty, span)?;
        let stored = name.ends_with(".take");
        self.json_reads = if stored { "take" } else { "read" };
        let give = |w: &mut Self, value: &Val| {
            w.line(format!("store {written} {}, ptr %out", value.code));
            w.end_with("ret ptr null");
        };
        let pass = |w: &mut Self, call: String| {
            let problem = w.value(call);
            w.end_with(&format!("ret ptr {problem}"));
        };
        match ty {
            Ty::Int | Ty::Sized(_) => {
                let (low, high) = ty.range().unwrap_or_default();
                let title = self.text(if let Ty::Sized(name) = ty { name } else { "" });
                let wide = self.place("i64");
                let problem = self.value(format!("call ptr @invar_json_read_whole(ptr %json, i64 {low}, i64 {high}, ptr {title}, ptr {wide})"));
                self.json_check(&problem, None)?;
                let number = self.value(format!("load i64, ptr {wide}"));
                let number = self.narrow(number, ty, span)?;
                give(self, &Val::new(ty.clone(), number));
            }
            Ty::Float if stored => pass(self, "call ptr @invar_json_read_any_float(ptr %json, ptr %out)".into()),
            Ty::Id(_) if stored => pass(self, "call ptr @invar_json_read_id(ptr %json, ptr %out)".into()),
            Ty::Named(id) if stored && self.entity(ty).is_some() => {
                let title = self.text(&self.program.types[*id].name);
                pass(self, format!("call ptr @invar_json_read_link(ptr %json, i64 {id}, ptr {title}, ptr %out)"));
            }
            Ty::Float | Ty::Bool | Ty::Decimal | Ty::Date | Ty::Str | Ty::Char => {
                let what = match ty {
                    Ty::Float => "float",
                    Ty::Bool => "bool",
                    Ty::Decimal => "decimal",
                    Ty::Date => "date",
                    Ty::Str => "text",
                    _ => "char",
                };
                pass(self, format!("call ptr @invar_json_read_{what}(ptr %json, ptr %out)"));
            }
            Ty::Optional(inner) => {
                let (some, none) = (self.fresh("some"), self.fresh("none"));
                let empty = self.value("call zeroext i1 @invar_json_is_null(ptr %json)");
                self.split(&empty, &none, &some);
                self.label_after_jump(&none);
                let nothing = self.none(ty, span)?;
                give(self, &nothing);
                self.label_after_jump(&some);
                let value = self.json_get("%json", inner, None)?;
                let value = self.convert(value, ty, span)?;
                give(self, &value);
            }
            Ty::List(element) | Ty::Set(element) => {
                let (kind, read) = (self.shape_name(ty), self.json_name(self.json_reads, element, span)?);
                let what = if matches!(ty, Ty::List(_)) { "list" } else { "set" };
                pass(self, format!("call ptr @invar_json_read_{what}(ptr %json, ptr {kind}, ptr {read}, ptr %out)"));
            }
            Ty::Map(key, held) => {
                let kind = self.shape_name(ty);
                let (first, second) = (self.json_name(self.json_reads, key, span)?, self.json_name(self.json_reads, held, span)?);
                pass(self, format!("call ptr @invar_json_read_map(ptr %json, ptr {kind}, ptr {first}, ptr {second}, i1 zeroext {}, ptr %out)", **key == Ty::Str));
            }
            Ty::Tuple(types) => {
                let count = types.len();
                let first = self.value(format!("call ptr @invar_json_part(ptr %json, i64 0, i64 {count})"));
                let (good, bad) = (self.fresh("good"), self.fresh("bad"));
                let wrong = self.value(format!("icmp eq ptr {first}, null"));
                self.split(&wrong, &bad, &good);
                self.label_after_jump(&bad);
                self.json_wrong("%json", "a list");
                self.label_after_jump(&good);
                let mut values = Vec::new();
                for (i, part) in types.iter().enumerate() {
                    let json = self.value(format!("call ptr @invar_json_part(ptr %json, i64 {i}, i64 {count})"));
                    values.push(self.json_get(&json, part, None)?);
                }
                let value = self.tuple(ty.clone(), &values, span)?;
                give(self, &value);
            }
            Ty::Named(id) => {
                let info = &self.program.types[*id];
                match &info.kind {
                    TypeKindInfo::Distinct(inner) => {
                        let read = self.json_name(self.json_reads, inner, span)?;
                        pass(self, format!("call ptr {read}(ptr %json, ptr %out)"));
                    }
                    TypeKindInfo::Data(_) => {
                        let (good, bad) = (self.fresh("good"), self.fresh("bad"));
                        let fits = self.value("call zeroext i1 @invar_json_is_object(ptr %json)");
                        self.split(&fits, &good, &bad);
                        self.label_after_jump(&bad);
                        self.json_wrong("%json", &format!("a `{}`", info.name));
                        self.label_after_jump(&good);
                        let value = self.json_object("%json", *id, 0)?;
                        give(self, &value);
                    }
                    TypeKindInfo::Enum(all) => {
                        let names: Vec<String> = all.iter().map(|(n, _)| format!("ptr {}", self.text(n))).collect();
                        let plain: Vec<String> = all.iter().map(|(_, fields)| format!("i8 {}", u8::from(fields.is_empty()))).collect();
                        let (count, title) = (all.len(), self.text(&info.name));
                        let _ = writeln!(self.globals, "{name}.names = private constant [{count} x ptr] [{}]\n{name}.plain = private constant [{count} x i8] [{}]", names.join(", "), plain.join(", "));
                        let (inside, why) = (self.place("ptr"), self.place("ptr"));
                        let found = self.value(format!("call i64 @invar_json_variant(ptr %json, ptr {title}, ptr {name}.names, ptr {name}.plain, i64 {count}, ptr {inside}, ptr {why})"));
                        for i in 0..count {
                            let (same, other) = (self.fresh("same"), self.fresh("other"));
                            let fits = self.value(format!("icmp eq i64 {found}, {i}"));
                            self.split(&fits, &same, &other);
                            self.label_after_jump(&same);
                            let json = self.value(format!("load ptr, ptr {inside}"));
                            let value = self.json_object(&json, *id, i)?;
                            give(self, &value);
                            self.label_after_jump(&other);
                        }
                        let problem = self.value(format!("load ptr, ptr {why}"));
                        self.end_with(&format!("ret ptr {problem}"));
                    }
                    _ => return refuse(span, "JSON for a value of this type"),
                }
            }
            _ => return refuse(span, "JSON for a value of this type"),
        }
        self.finish(&format!("ptr {name}(ptr %json, ptr %out)"));
        Ok(())
    }
}
