//! Values whose type is a trait.
//!
//! Such a value is an object that holds the value itself. Its kind says which type that has. For each function of a trait that
//! is called this way there is one that looks at the kind and calls the right function. Those are written last, when all
//! the types are known that the program turns into values of a trait.

use super::*;

impl<'a> Writer<'a> {
    fn wrapper_kind(&mut self, ty: &Ty) -> String {
        let name = format!("@q{}", self.type_number(ty));
        if self.wanted.insert(name.clone()) {
            self.wrapped.push(ty.clone());
            self.jobs.push(Job::Wrapped(ty.clone(), name.clone()));
        }
        name
    }

    /// Turns a value into one of a trait that its type has.
    pub(super) fn wrap(&mut self, value: Val, to: &Ty, span: Span) -> Made {
        if self.is_trait(&value.ty) || matches!(value.ty, Ty::None | Ty::Void | Ty::Errors(_) | Ty::Optional(_)) {
            return refuse(span, "this conversion");
        }
        self.known(&value.ty, span)?;
        let kind = self.wrapper_kind(&value.ty);
        let object = self.object_of(&kind, std::slice::from_ref(&value), span)?;
        Ok(Val::new(to.clone(), object))
    }

    /// A value of a trait as text, outside other values.
    pub(super) fn show_wrapped(&mut self, value: Val, span: Span) -> Made {
        self.known(&value.ty, span)?;
        let i = self.dispatcher_number(None);
        Ok(Val::new(Ty::Str, self.value(format!("call ptr @d{i}(ptr {})", value.code))))
    }

    /// The number of the function that calls a trait's function, or that shows a value if there is none.
    fn dispatcher_number(&mut self, function: Option<&'a Function>) -> usize {
        let same = |f: &Option<&Function>| f.map(std::ptr::from_ref) == function.map(std::ptr::from_ref);
        self.promises.iter().position(|(f, _)| same(f)).unwrap_or_else(|| {
            self.promises.push((function, usize::MAX));
            self.promises.len() - 1
        })
    }

    /// Calls a function that a trait promises. Callers use the names and defaults of the trait.
    pub(super) fn call_promised(&mut self, this: Val, function: &'a Function, args: &'a [Arg], span: Span) -> Made {
        let Some(signature) = self.promise(function) else { return refuse(span, "this function of a trait") };
        let values = self.call_args(&function.params, &signature.params, &Known::new(), Some(&this), args, span)?;
        let Some(values) = values else { return Ok(Val::never()) };
        let dynamic = self.is_trait(&this.ty);
        let ty = this.ty.clone();
        let values: Vec<Val> = std::iter::once(this).chain(values).collect();
        if !dynamic {
            let Some(id) = self.attached_function(&ty, &function.name.text) else { return refuse(span, "this function of a trait") };
            let value = self.call_ready(id, &Known::new(), &values, span)?;
            return self.convert(value, &signature.result, span);
        }
        let i = self.dispatcher_number(Some(function));
        self.call_code(&format!("@d{i}"), &signature, &values, span)
    }

    fn promise(&self, function: &Function) -> Option<Signed> {
        let signature = self.program.promised.get(&function.name.span).filter(|s| s.generics.is_empty())?;
        Some(Signed {
            params: signature.params.iter().map(|p| p.ty.clone()).collect(),
            result: signature.result.clone(),
            fails: signature.fails.clone(),
        })
    }

    /// What to write next. When nothing else is left, that is a function of a trait for which there are new types.
    pub(super) fn next_job(&mut self) -> Made<Option<Job>> {
        while self.jobs.is_empty() {
            let count = self.wrapped.len();
            let Some(i) = self.promises.iter().position(|(_, done)| *done != count) else { return Ok(None) };
            self.promises[i].1 = count;
            let functions = std::mem::take(&mut self.functions);
            match self.promises[i].0 {
                Some(function) => self.dispatcher(i, function)?,
                None => self.plain_text(i)?,
            }
            let code = std::mem::replace(&mut self.functions, functions);
            self.dispatchers.insert(i, code);
        }
        Ok(self.jobs.pop())
    }

    /// Text and characters have quotes only inside other values, and the kind writes them as inside one.
    fn plain_text(&mut self, i: usize) -> Made<()> {
        let span = Span::default();
        let this = Val::new(Ty::Errors(Vec::new()), "%self");
        let found = self.kind_of(&this);
        for ty in self.wrapped.clone() {
            if !matches!(self.bare(&ty), Ty::Str | Ty::Char) {
                continue;
            }
            let other = self.same_kind(&found, &ty);
            let inner = self.field("%self", std::slice::from_ref(&ty), 0, span)?;
            self.keep(&inner);
            let text = self.show(inner, false, span)?;
            self.drop_value(&this);
            self.end_with(&format!("ret ptr {}", text.code));
            self.label(&other);
        }
        let text = self.show(this, true, span)?;
        self.end_with(&format!("ret ptr {}", text.code));
        self.finish(&format!("ptr @d{i}(ptr %self)"));
        Ok(())
    }

    /// Goes on if a kind is that of this type, and otherwise at the label that it returns.
    fn same_kind(&mut self, found: &str, ty: &Ty) -> String {
        let (kind, same, other) = (self.wrapper_kind(ty), self.fresh("same"), self.fresh("other"));
        let fits = self.value(format!("icmp eq ptr {found}, {kind}"));
        self.split(&fits, &same, &other);
        self.label_after_jump(&same);
        other
    }

    fn dispatcher(&mut self, i: usize, function: &'a Function) -> Made<()> {
        let span = function.name.span;
        let Some(signature) = self.promise(function) else { return refuse(span, "this function of a trait") };
        let fails = self.can_fail(&signature.fails);
        self.body.result = Some(signature.result.clone());
        self.body.outcome = if fails { Outcome::Returned } else { Outcome::Never };
        let (mut head, mut args) = (vec!["ptr %self".to_string()], Vec::new());
        for (i, ty) in signature.params.iter().enumerate() {
            head.push(format!("{} %a{i}", self.known(ty, span)?));
            args.push(Val::new(ty.clone(), format!("%a{i}")));
        }
        // Any type will do to drop the object.
        let this = Val::new(Ty::Errors(Vec::new()), "%self");
        let found = self.kind_of(&this);
        for ty in self.wrapped.clone() {
            let has_trait = self.program.attached.iter().any(|a| a.ty == ty && a.traits.iter().any(|(id, _)| matches!(self.program.types[*id].kind, TypeKindInfo::Trait(all) if all.iter().any(|f| std::ptr::eq(f, function)))));
            let Some(id) = self.attached_function(&ty, &function.name.text).filter(|_| has_trait) else { continue };
            let other = self.same_kind(&found, &ty);
            let inner = self.field("%self", std::slice::from_ref(&ty), 0, span)?;
            self.keep(&inner);
            self.drop_value(&this);
            let values: Vec<Val> = std::iter::once(inner).chain(args.iter().cloned()).collect();
            let value = if fails { self.passing(span, |w| w.call_ready(id, &Known::new(), &values, span))? } else { self.call_ready(id, &Known::new(), &values, span)? };
            self.give_back(value, span)?;
            self.label_after_jump(&other);
        }
        let written = self.result_type(&signature.result, fails, span)?;
        self.finish(&format!("{written} @d{i}({})", head.join(", ")));
        Ok(())
    }
}
