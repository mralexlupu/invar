//! The functions that compiled code calls.
//!
//! Every argument and result is one 64-bit number: an address, a small number or a `Span` in one. Most work on values
//! that lie in the frame of the code. Unless it says otherwise, a function leaves those it gets as they are, and what it
//! puts somewhere replaces a value that was there. Where a comment says that it takes a value, it leaves `Void` behind.
//! A function that can stop early gives 1 if it did, and then `Machine::pending` says why.

use super::parallel::OpenScope;
use super::pipelines::Running;
use super::*;

type V = Value<'static>;
type M = Machine<'static, 'static>;

/// The address of a function in the table.
#[repr(transparent)]
pub(crate) struct Address(*const ());
// SAFETY: these are addresses of functions.
unsafe impl Sync for Address {}

/// Where compiled code finds these in the machine.
pub(crate) const LIMIT_AT: i32 = std::mem::offset_of!(M, stack_limit) as i32;
pub(crate) const STOPS_AT: i32 = std::mem::offset_of!(M, stops) as i32;
pub(crate) const HELPERS_AT: i32 = std::mem::offset_of!(M, helpers) as i32;

/// A place in the source as one number. Programs are smaller than 4 GB.
pub(crate) fn pack_span(span: Span) -> u64 {
    span.start as u64 | (span.end as u64) << 32
}

/// Something that compiled code passes as a number.
trait Raw {
    fn of(raw: u64) -> Self;
}
macro_rules! raw {
    ($($ty:ty),*) => { $(impl Raw for $ty { fn of(raw: u64) -> Self { raw as $ty } })* };
}
raw!(u32, usize, i64, u64, *mut V, *const V, *mut OpenScope<'static>, *mut Running<'static>, *mut Stop<'static>, *const u64);
impl Raw for bool {
    fn of(raw: u64) -> Self {
        raw & 1 != 0
    }
}
impl Raw for Span {
    fn of(raw: u64) -> Self {
        Span::new(raw as u32 as usize, (raw >> 32) as usize)
    }
}

/// An operator as compiled code passes it. 0 is none.
pub(crate) fn operator(op: Option<BinaryOp>) -> i64 {
    op.map_or(0, |op| OPERATORS.iter().position(|o| *o == op).expect("every operator is there") as i64 + 1)
}
const OPERATORS: [BinaryOp; 16] = {
    use BinaryOp::*;
    [Add, Sub, Mul, Div, Rem, AddWrap, SubWrap, MulWrap, Equal, NotEqual, Less, LessEqual, Greater, GreaterEqual, And, Or]
};
impl Raw for Option<BinaryOp> {
    fn of(raw: u64) -> Self {
        raw.checked_sub(1).and_then(|i| OPERATORS.get(i as usize)).copied()
    }
}

fn keep(m: &mut M, result: Eval<'static, ()>) -> u64 {
    match result {
        Ok(()) => 0,
        Err(stop) => {
            m.pending = Some(stop);
            1
        }
    }
}

// SAFETY, for the functions below and all that follows: compiled code passes the addresses of values in its frame, which
// are all there and hold something. Nothing else refers to them while a function works.

unsafe fn put(to: *mut V, value: V) -> u64 {
    unsafe { *to = value };
    0
}
unsafe fn give(m: &mut M, result: Eval<'static>, to: *mut V) -> u64 {
    match result {
        Ok(value) => unsafe { put(to, value) },
        Err(stop) => keep(m, Err(stop)),
    }
}
unsafe fn take(from: *mut V) -> V {
    unsafe { std::ptr::replace(from, Value::Void) }
}
unsafe fn take_all(from: *mut V, count: usize) -> Vec<V> {
    (0..count).map(|i| unsafe { take(from.add(i)) }).collect()
}
/// A value that may be absent, which compiled code says with the address 0.
unsafe fn maybe(from: *const V) -> Option<&'static V> {
    unsafe { from.as_ref() }
}

/// Defines the functions, a name for each, and the table of their addresses.
macro_rules! helpers {
    ($($(#[$note:meta])* fn $name:ident($m:ident $(, $arg:ident: $ty:ty)*) $body:block)*) => {
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub(crate) enum Helper { $($(#[$note])* $name),* }

        $($(#[$note])*
        extern "C" fn $name($m: *mut M $(, $arg: u64)*) -> u64 {
            // SAFETY: compiled code passes on the machine that runs it, and does not use it meanwhile.
            #[allow(unused_variables)]
            let $m = unsafe { &mut *$m };
            $(let $arg = <$ty as Raw>::of($arg);)*
            #[allow(unused_unsafe)]
            unsafe { $body }
        })*

        pub(crate) static TABLE: [Address; [$(Helper::$name),*].len()] = [$(Address($name as *const ())),*];
    };
}

fn code_of(result: u64, code: u64) -> u64 {
    // What it was before still holds unless this stopped.
    if result == 0 { code } else { 1 }
}

/// How code of a loop or scope ended: 0 normally, 1 because something stopped, and otherwise by leaving it.
fn ended(m: &mut M, code: u64) -> Eval<'static, ()> {
    match code {
        0 => Ok(()),
        1 => Err(m.pending.take().unwrap_or(Stop::Cancel)),
        _ => Err(Stop::Break),
    }
}

helpers! {
    // ---------------------------------------------------------------- Values

    fn drop_values(m, from: *mut V, count: usize) {
        for i in 0..count {
            drop(take(from.add(i)));
        }
        0
    }
    fn copy(m, from: *const V, to: *mut V) { put(to, (*from).clone()) }
    /// For a value that is not what the checker said.
    fn surprise(m, span: Span) { keep(m, crash(span, "a value has another type here than was expected; this is a bug in Sorrel")) }

    /// A number in the source that is not an `Int` or `Float`. Without a type, `kinds` says what it is.
    fn number(m, text: usize, negative: bool, ty: usize, span: Span, kinds: u32, to: *mut V) {
        let text = &m.program.texts[text];
        let whole = || text.parse::<i128>().ok().map(|n| if negative { -n } else { n });
        let int = || whole().and_then(|n| n.try_into().ok()).map(Value::Int);
        let ty = &m.program.tys[ty];
        let value = match m.loaded.kind_of(ty, kinds) {
            // Beside another value, which has the type. `alike` turns it into that.
            None | Some(Ty::Int) => int(),
            Some(Ty::Sized(name)) => {
                let name: &'static str = name;
                let (low, high) = sized_range(name);
                whole().filter(|n| (low..=high).contains(n)).map(|n| Value::Sized(name, n))
            }
            Some(Ty::Float) => text.parse::<f64>().ok().map(|n| Value::Float(if negative { -n } else { n })),
            Some(Ty::Decimal) => match text.contains('.') {
                true => Decimal::parse(text).and_then(|n| if negative { n.negate() } else { Some(n) }).map(Value::Decimal),
                false => whole().map(|n| Value::Decimal(Decimal::whole(n))),
            },
            _ => None,
        };
        let value = value.map_or_else(|| crash(span, "this number does not fit in its type"), Ok);
        give(m, value, to)
    }
    fn decimal(m, place: usize, to: *mut V) { put(to, Value::Decimal(m.program.decimals[place])) }
    /// A sized number out of a register.
    fn sized(m, ty: usize, value: i64, to: *mut V) { put(to, Value::Sized(SIZED[ty].0, value.into())) }
    fn letter(m, c: u32, to: *mut V) { put(to, Value::Char(char::from_u32(c).unwrap_or_default())) }
    fn literal(m, text: usize, to: *mut V) { put(to, Value::Str(m.program.texts[text].clone())) }
    fn embedded(m, file: usize, to: *mut V) {
        let (bytes, is_text) = &m.program.embedded[file];
        put(to, if *is_text { Value::text(String::from_utf8_lossy(bytes)) } else { Value::Bytes(bytes.clone()) })
    }
    /// Takes the values for the holes.
    fn text(m, template: usize, from: *mut V, to: *mut V) {
        let mut out = String::new();
        let mut next = from;
        for part in &m.program.templates[template] {
            match part {
                Some(text) => out.push_str(text),
                None => {
                    match take(next) {
                        Value::Str(text) => out.push_str(&text),
                        value => out.push_str(&m.show(&value)),
                    }
                    next = next.add(1);
                }
            }
        }
        put(to, Value::text(out))
    }
    /// A list, or the collection that the type says. Takes the elements.
    fn list(m, from: *mut V, count: usize, ty: usize, span: Span, to: *mut V) {
        let items = take_all(from, count);
        let made = match m.program.tys[ty].present() {
            Ty::Set(_) => Ok(Value::set(items)),
            Ty::Generic(id, _) | Ty::Named(id) => m.collection(*id, items, span),
            _ => Ok(Value::list(items)),
        };
        give(m, made, to)
    }
    /// Takes the keys and values, which come in turn.
    fn map(m, from: *mut V, count: usize, ty: usize, span: Span, to: *mut V) {
        let mut items = take_all(from, count * 2).into_iter();
        let pairs = std::iter::from_fn(|| Some((items.next()?, items.next()?)));
        let made = match m.program.tys[ty].present() {
            // The same key can come more than once.
            Ty::Generic(crate::check::MULTI_MAP, _) => Ok(stored_as(crate::check::MULTI_MAP, pairs.map(|pair| Value::Entry(Arc::new(pair))).collect())),
            Ty::Generic(kind @ (SORTED_MAP | BI_MAP), _) => m.converted(*kind, Value::Map(Arc::new(Table::of(pairs))), span),
            _ => Ok(Value::Map(Arc::new(Table::of(pairs)))),
        };
        give(m, made, to)
    }
    /// Takes the parts.
    fn tuple(m, from: *mut V, count: usize, to: *mut V) { put(to, Value::Tuple(parts(take_all(from, count)))) }
    fn range(m, start: i64, end: i64, inclusive: bool, to: *mut V) {
        put(to, Value::Range(Arc::new(Range::new(start.into(), i128::from(end) + i128::from(inclusive)))))
    }
    /// Takes the fields.
    fn variant(m, id: usize, variant: usize, from: *mut V, count: usize, to: *mut V) {
        put(to, Value::Enum(id, variant, parts(take_all(from, count))))
    }
    /// Takes the fields.
    fn data(m, id: usize, from: *mut V, count: usize, to: *mut V) {
        let made = m.make_data(id, take_all(from, count));
        give(m, made, to)
    }
    /// Takes the value.
    fn distinct(m, id: usize, from: *mut V, to: *mut V) { put(to, Value::Distinct(id, Arc::new(take(from)))) }
    /// Takes the fields.
    fn entity(m, id: usize, from: *mut V, count: usize, span: Span, to: *mut V) {
        let made = m.create(id, take_all(from, count), span);
        give(m, made, to)
    }
    fn open_store(m, id: usize, path: *const V, span: Span, to: *mut V) {
        let opened = match &*path {
            Value::Str(path) => m.open_store(id, path, span),
            _ => unsupported(span, "this path"),
        };
        give(m, opened, to)
    }
    /// Takes the value, or makes an empty collection without one.
    fn converted(m, kind: usize, from: *mut V, span: Span, to: *mut V) {
        let from = if from.is_null() { Value::list(Vec::new()) } else { take(from) };
        let made = m.converted(kind, from, span);
        give(m, made, to)
    }
    fn grid(m, from: *const V, span: Span, to: *mut V) {
        let made = m.make_grid(&*from, &*from.add(1), &*from.add(2), span);
        give(m, made, to)
    }
    fn date(m, year: i64, month: i64, day: i64, span: Span, to: *mut V) {
        let made = m.make_date([year, month, day], span);
        give(m, made, to)
    }
    /// Takes the list, if there is one.
    fn buffer(m, from: *mut V, to: *mut V) {
        let items = match maybe(from).map(|_| take(from)) {
            Some(Value::List(items)) => items,
            _ => Arc::default(),
        };
        let made = m.buffer(items);
        put(to, made)
    }
    fn limit(m, most: i64, span: Span, to: *mut V) {
        let made = m.make_limit(most, span);
        give(m, made, to)
    }
    fn shared_map(m, to: *mut V) {
        let made = m.make_shared_map();
        put(to, made)
    }
    /// A `Mutex` or an `Atomic`. Takes the value.
    fn shared(m, from: *mut V, is_mutex: bool, span: Span, to: *mut V) {
        let made = m.make_shared(take(from), is_mutex, span);
        give(m, made, to)
    }
    /// Takes the value, and changes one field of the `data` with it.
    fn change(m, object: *mut V, changes: usize, i: usize, from: *mut V, span: Span) {
        let result = match &mut *object {
            Value::Data(id, values) => m.set_field(*id, values, &m.program.changes[changes][i], take(from), span),
            _ => unsupported(span, "this `with`"),
        };
        keep(m, result)
    }
    fn changed(m, object: *const V, changes: usize) {
        let result = m.check_changed(&*object, &m.program.changes[changes]);
        keep(m, result)
    }
    fn constant(m, id: usize, name: usize, span: Span, to: *mut V) {
        let value = m.constant(id, &m.program.names[name], span);
        give(m, value, to)
    }
    /// `Int.max`, `Date.today()` and so on.
    fn built_in(m, first: usize, name: usize, arg: *mut V, span: Span, to: *mut V) {
        let arg = if arg.is_null() { Value::Void } else { take(arg) };
        let (first, name) = (&m.program.names[first], &m.program.names[name]);
        let value = m.built_in(first, name, arg, span);
        give(m, value, to)
    }

    // ---------------------------------------------------------------- Calculation

    /// Takes the left value, so that `a + [b]` can add to `a` in place if nothing else holds it.
    fn calculate(m, op: Option<BinaryOp>, a: *mut V, b: *const V, span: Span, to: *mut V) {
        let result = match op {
            Some(op) => m.calculate(op, take(a), &*b, span),
            None => unsupported(span, "this calculation"),
        };
        give(m, result, to)
    }
    fn calculate_ints(m, op: Option<BinaryOp>, a: i64, b: i64, span: Span, to: *mut V) {
        let result = arithmetic(op.unwrap_or(BinaryOp::Add), Value::Int(a), &Value::Int(b), span);
        give(m, result, to)
    }
    fn calculate_sized(m, op: Option<BinaryOp>, ty: usize, a: i64, b: i64, span: Span, to: *mut V) {
        let name = SIZED[ty].0;
        let result = arithmetic(op.unwrap_or(BinaryOp::Add), Value::Sized(name, a.into()), &Value::Sized(name, b.into()), span);
        give(m, result, to)
    }
    fn negate(m, from: *const V, span: Span, to: *mut V) {
        let result = match &*from {
            Value::Float(n) => Ok(Value::Float(-n)),
            Value::Int(n) => arithmetic(BinaryOp::Sub, Value::Int(0), &Value::Int(*n), span),
            Value::Sized(name, n) => arithmetic(BinaryOp::Sub, Value::Sized(name, 0), &Value::Sized(name, *n), span),
            Value::Decimal(n) => n.negate().map_or_else(|| crash(span, TOO_MANY_DIGITS), |n| Ok(Value::Decimal(n))),
            _ => unsupported(span, "this `-`"),
        };
        give(m, result, to)
    }
    /// 0 or 1, or 2 if it stopped.
    fn compare(m, op: Option<BinaryOp>, a: *const V, b: *const V, span: Span) {
        match m.compare_values(op.unwrap_or(BinaryOp::Equal), &*a, &*b, span) {
            Ok(holds) => holds.into(),
            Err(stop) => keep(m, Err(stop)) + 1,
        }
    }
    /// As a pattern compares.
    fn same(m, a: *const V, b: *const V) { u64::from(*a == *b) }
    /// Whether a value lies between two others.
    fn between(m, value: *const V, start: *const V, end: *const V, inclusive: bool) {
        let last = if inclusive { BinaryOp::LessEqual } else { BinaryOp::Less };
        u64::from(compare_simple(BinaryOp::LessEqual, &*start, &*value) && compare_simple(last, &*value, &*end))
    }
    fn untrue(m, span: Span) { keep(m, crash(span, "this is not true")) }
    fn untrue_comparison(m, a: *const V, b: *const V, span: Span) {
        let help = format!("the left side is {}, and the right side is {}", show(m.program, &*a, true), show(m.program, &*b, true));
        keep(m, Err(Stop::Crash(Box::new(Diag::new(span, "this is not true").help(help)))))
    }

    // ---------------------------------------------------------------- Variables and places

    /// Turns the value of a variable into one that closures can share.
    fn cell(m, at: *mut V) { put(at, Value::Cell(Slot::new(take(at).into()))) }
    fn cell_get(m, cell: *const V, to: *mut V) {
        if let Value::Cell(slot) = &*cell {
            let value = slot.borrow().clone();
            put(to, value);
        }
        0
    }
    /// Takes the value.
    fn cell_set(m, cell: *const V, from: *mut V) {
        if let Value::Cell(slot) = &*cell {
            drop(slot.replace(take(from)));
        }
        0
    }
    fn place_of_cell(m, cell: *const V, to: *mut V) {
        match &*cell {
            Value::Cell(slot) => put(to, new_place(Root::Slot(slot.clone()))),
            _ => unreachable!("a variable that is made wrongly"),
        }
    }
    fn place_of_local(m, at: *mut V, to: *mut V) { put(to, new_place(Root::Local(at))) }
    /// Takes the value, which is in no variable, so changing it has no effect.
    fn place_of_value(m, from: *mut V, to: *mut V) { put(to, new_place(Root::Slot(Slot::new(take(from).into())))) }
    fn place_of_field(m, entity: *const V, field: usize, span: Span, to: *mut V) {
        match &*entity {
            Value::Entity(entity) => put(to, new_place(Root::Field(entity.clone(), field))),
            _ => keep(m, unsupported(span, "this field")),
        }
    }
    /// What a name of `for var` in a view stands for.
    fn place_of_bound(m, name: usize, span: Span, to: *mut V) {
        match m.bound_place(&m.program.names[name]) {
            Some(place) => put(to, Value::Place(Rc::new(place))),
            None => keep(m, unsupported(span, "this name")),
        }
    }
    fn place_member(m, place: *mut V, name: usize, span: Span) {
        let found = m.member_place(taken_place(place), &m.program.names[name], span).map(|p| Value::Place(Rc::new(p)));
        give(m, found, place)
    }
    fn place_part(m, place: *mut V, i: usize) {
        let mut found = taken_place(place);
        found.steps.push(Step::Field(i));
        put(place, Value::Place(Rc::new(found)))
    }
    /// Takes the index.
    fn place_index(m, place: *mut V, at: *mut V, span: Span) {
        let mut found = taken_place(place);
        found.steps.push(Step::Index(take(at), span));
        put(place, Value::Place(Rc::new(found)))
    }
    fn place_read(m, place: *const V, to: *mut V) {
        let place = place_at(place);
        let value = m.read(&place.root, &place.steps);
        give(m, value, to)
    }
    /// Takes the value.
    fn assign(m, place: *const V, op: Option<BinaryOp>, from: *mut V, span: Span) {
        let place = place_at(place);
        let result = m.assign(&place.root, &place.steps, op, take(from), span);
        keep(m, result)
    }
    /// As `assign`, for a whole variable.
    fn assign_variable(m, at: *mut V, op: Option<BinaryOp>, from: *mut V, span: Span) {
        if let (Some(op), Value::Decimal(_) | Value::Int(_) | Value::Float(_) | Value::Sized(..)) = (op, &*at) {
            let result = arithmetic(op, (*at).clone(), &*from, span);
            return give(m, result, at);
        }
        let root = if let Value::Cell(slot) = &*at { Root::Slot(slot.clone()) } else { Root::Local(at) };
        let result = m.assign(&root, &[], op, take(from), span);
        keep(m, result)
    }
    /// Takes the value.
    fn assign_field(m, entity: *const V, field: usize, op: Option<BinaryOp>, from: *mut V, span: Span) {
        let result = match &*entity {
            Value::Entity(entity) => m.assign(&Root::Field(entity.clone(), field), &[], op, take(from), span),
            _ => unsupported(span, "this field"),
        };
        keep(m, result)
    }
    /// `object[at] = value`, where the object is a variable, or the field of an entity if `field` is not 0. Takes both values.
    fn assign_index(m, object: *mut V, field: usize, at: *mut V, at_span: Span, op: Option<BinaryOp>, from: *mut V, span: Span) {
        // The usual cases need no `Place`. What is replaced is dropped last, because that can run into anything.
        if let (0, Value::Int(i)) = (field, &*at)
            && let Ok(i) = usize::try_from(*i)
        {
            let mut shared = if let Value::Buffer(buffer) = &*object { Some(buffer.items.borrow_mut()) } else { None };
            let items = match (&mut shared, &mut *object) {
                (Some(items), _) => Some(&mut **items),
                (None, Value::List(items)) => Some(items),
                _ => None,
            };
            if let Some(items) = items.filter(|items| i < items.len()) {
                let place = &mut Arc::make_mut(items)[i];
                let new = match (op, &*place, &*from) {
                    (None, ..) => Some(Ok(take(from))),
                    (Some(op), Value::Int(_) | Value::Float(_), new) => Some(arithmetic(op, place.clone(), new, span)),
                    _ => None,
                };
                if let Some(new) = new {
                    let result = new.map(|new| std::mem::replace(place, new));
                    drop(shared);
                    return keep(m, result.map(drop));
                }
            }
        }
        let root = match (&*object, field) {
            (Value::Entity(entity), 1..) => Root::Field(entity.clone(), field - 1),
            (Value::Cell(slot), _) => Root::Slot(slot.clone()),
            _ => Root::Local(object),
        };
        let step = Step::Index(take(at), at_span);
        let result = m.assign(&root, std::slice::from_ref(&step), op, take(from), span);
        keep(m, result)
    }
    /// Whether `remove` can change the value at this place without a copy.
    fn is_table(m, place: *const V) {
        let place = place_at(place);
        match m.read(&place.root, &place.steps) {
            Ok(value) => u64::from(matches!(value, Value::Map(_) | Value::Set(_))),
            Err(_) => 0,
        }
    }
    /// Takes the arguments.
    fn remove_in_place(m, place: *const V, name: usize, args: *mut V, count: usize, span: Span) {
        let result = m.remove_in_place(place_at(place), &m.program.names[name], take_all(args, count), span);
        keep(m, result)
    }
    /// After a step of `for var`, with the values that its names have now. `stopped` says that an error is on its way, and
    /// then it stays so unless this stops too. Takes the names.
    fn write_back(m, place: *const V, at: i64, item: *const V, pattern: usize, names: *mut V, count: usize, span: Span, stopped: bool) {
        if stopped && matches!(m.pending, Some(Stop::Crash(_))) {
            return 1;
        }
        let changed = rebuild(&m.program.patterns[pattern], &*item, &mut take_all(names, count).into_iter());
        if changed == *item {
            return stopped.into();
        }
        let before = m.pending.take();
        let place = place_at(place);
        let mut steps = place.steps.clone();
        steps.push(Step::Index(Value::Int(at), span));
        let result = m.assign(&place.root, &steps, None, changed, span);
        if result.is_ok() {
            m.pending = before;
            return stopped.into();
        }
        keep(m, result)
    }

    // ---------------------------------------------------------------- Members

    /// A field whose place in the type is known.
    fn part(m, object: *const V, i: usize, span: Span, to: *mut V) {
        match &*object {
            Value::Data(_, fields) => put(to, fields[i].clone()),
            Value::Entity(entity) => {
                if let Some((owner, wide)) = &mut m.reading {
                    *wide |= !std::ptr::eq(*owner, Rc::as_ptr(entity));
                }
                let value = entity.fields.borrow()[i].clone();
                put(to, value)
            }
            _ => keep(m, unsupported(span, "this field")),
        }
    }
    fn member(m, object: *const V, name: usize, span: Span, to: *mut V) {
        let value = m.member(&*object, &m.program.names[name], span);
        give(m, value, to)
    }
    fn index(m, object: *const V, at: *const V, span: Span, to: *mut V) {
        let value = m.index(&*object, &*at, span);
        give(m, value, to)
    }
    fn index_int(m, object: *const V, at: i64, span: Span, to: *mut V) {
        let at_place = usize::try_from(at).unwrap_or(usize::MAX);
        let found = match &*object {
            Value::List(items) => items.get(at_place).cloned(),
            Value::Buffer(buffer) => buffer.items.borrow().get(at_place).cloned(),
            _ => None,
        };
        if let Some(item) = found {
            return put(to, item);
        }
        let value = m.index(&*object, &Value::Int(at), span);
        give(m, value, to)
    }
    /// `items[1..<4]`, where each end can be missing.
    fn slice(m, object: *const V, start: *const V, end: *const V, inclusive: bool, span: Span, to: *mut V) {
        let value = m.part_of_list(&*object, maybe(start).cloned(), maybe(end).cloned(), inclusive, span);
        give(m, value, to)
    }
    /// The length of what has one that is quick to find, or -1.
    fn length(m, object: *const V) {
        let length = match &*object {
            Value::List(items) => items.len() as i64,
            Value::Buffer(buffer) => buffer.items.borrow().len() as i64,
            Value::Map(table) | Value::Set(table) => table.len() as i64,
            _ => -1,
        };
        length as u64
    }

    // ---------------------------------------------------------------- Calls

    /// The stack is used up, or the task was cancelled.
    fn halt(m, span: Span) {
        let result = m.guard_stack(span);
        keep(m, result)
    }
    fn go_on(m) {
        let result = m.go_on();
        keep(m, result)
    }
    /// Takes what the closure uses from around it.
    fn closure(m, code: u32, from: *mut V, count: usize, kinds: u32, to: *mut V) {
        let made = m.closure(code, take_all(from, count), kinds);
        put(to, made)
    }
    fn function(m, id: usize, this: *const V, to: *mut V) { put(to, Value::Func(Rc::new(Func::Declared(id, maybe(this).cloned())))) }
    /// Which function a trait's function is for this value, counted from 1. 0 if it stopped.
    fn implementation(m, function: u32, this: *const V, span: Span) {
        match m.implementation(function, &*this, span) {
            Ok(id) => id as u64 + 1,
            Err(stop) => {
                keep(m, Err(stop));
                0
            }
        }
    }
    /// Takes the arguments.
    fn call_declared(m, id: usize, this: *const V, args: *mut V, count: usize, kinds: u32, span: Span, to: *mut V) {
        let result = m.call_declared(id, maybe(this), std::slice::from_raw_parts_mut(args, count), kinds, span);
        give(m, result, to)
    }
    /// Takes the arguments.
    fn call_value(m, function: *const V, args: *mut V, count: usize, span: Span, to: *mut V) {
        let result = m.call_with(&*function, std::slice::from_raw_parts_mut(args, count), span);
        give(m, result, to)
    }
    /// Takes the arguments, and the value it belongs to if it may.
    fn library(m, function: usize, this: *mut V, may_take: bool, args: *mut V, count: usize, kinds: u32, span: Span, to: *mut V) {
        let function = &m.program.library[function];
        let this = if this.is_null() { Value::Void } else if may_take { take(this) } else { (*this).clone() };
        let ty = function.ty.as_ref().map(|ty| m.loaded.kind_of(ty, kinds).unwrap_or(ty));
        let result = m.call_library(&function.group, &function.name, this, take_all(args, count), ty, span);
        give(m, result, to)
    }
    fn library_value(m, function: usize, this: *const V, kinds: u32, to: *mut V) {
        let function = &m.program.library[function];
        let ty = function.ty.as_ref().map(|ty| m.loaded.kind_of(ty, kinds).unwrap_or(ty));
        put(to, Value::Func(Rc::new(Func::Library(function, maybe(this).cloned().unwrap_or(Value::Void), ty))))
    }
    /// `f.then(g)` or `f.partial(value)`.
    fn joined(m, first: *const V, second: *const V, is_then: bool, to: *mut V) {
        let (first, second) = ((*first).clone(), (*second).clone());
        put(to, Value::Func(Rc::new(if is_then { Func::Joined(first, second) } else { Func::Partial(first, second) })))
    }
    /// The number types that the type parameters of what is called here stand for.
    fn kinds_at(m, site: usize, kinds: u32) {
        let filled = m.program.kinds[site].iter().filter_map(|(name, ty)| Some((*name, crate::native::number_type(m.loaded.kind_of(ty, kinds)?)?)));
        m.loaded.add_kinds(filled.collect()).into()
    }
    /// Takes the entity.
    fn table(m, store: *const V, table: usize, adds: bool, item: *mut V, span: Span, to: *mut V) {
        let result = m.table_call(&*store, table, adds, take(item), span);
        give(m, result, to)
    }
    fn saved(m, store: *const V, span: Span, to: *mut V) {
        let result = match &*store {
            Value::Entity(store) => m.wait_until_saved(store),
            _ => unsupported(span, "this store"),
        };
        give(m, result, to)
    }

    // ---------------------------------------------------------------- Stopping

    /// Takes the error.
    fn fail(m, error: *mut V, span: Span) { keep(m, Err(Stop::Leave(take(error), span))) }
    /// An error that `try` met leaves the function.
    fn leave(m, span: Span) {
        m.pending = m.pending.take().map(|stop| if let Stop::Fail(error) = stop { Stop::Leave(error, span) } else { stop });
        1
    }
    /// Whether what stopped is an error that `catch` gets. `to` can be 0.
    fn caught(m, to: *mut V) {
        match m.pending.take() {
            Some(Stop::Fail(error)) => {
                if !to.is_null() {
                    put(to, error);
                }
                1
            }
            stop => {
                m.pending = stop;
                0
            }
        }
    }
    /// An error that leaves a function is one that its caller gets.
    fn end_body(m) {
        m.pending = m.pending.take().map(|stop| if let Stop::Leave(error, _) = stop { Stop::Fail(error) } else { stop });
        1
    }
    /// After something that should fail. `failed` says whether it stopped.
    fn expect_failure(m, ty: usize, failed: bool, span: Span) {
        let wanted = &m.program.tys[ty];
        let name = m.type_name(wanted);
        let result = match m.pending.take().filter(|_| failed) {
            Some(Stop::Fail(error)) if error.has_type(wanted) => Ok(()),
            Some(Stop::Fail(error)) => {
                let help = format!("it failed with {}", m.show(&error));
                Err(Stop::Crash(Box::new(Diag::new(span, format!("this was expected to fail with `{name}`")).help(help))))
            }
            Some(stop) => Err(stop),
            None => crash(span, format!("this was expected to fail with `{name}`, but it did not fail")),
        };
        keep(m, result)
    }
    fn no_case(m, span: Span) { keep(m, crash(span, "no case matches; this is a bug in Sorrel")) }
    /// Before `defer` runs something. Puts away why the code stopped, if it did. Gives 0 after a crash, when nothing runs any more.
    fn put_away(m, stopped: bool) {
        match m.pending.take().filter(|_| stopped) {
            Some(Stop::Crash(diag)) => {
                m.pending = Some(Stop::Crash(diag));
                0
            }
            stop => Box::into_raw(Box::new(stop.unwrap_or(Stop::Break))) as u64,
        }
    }
    /// Afterwards: it stops for the same reason again, unless there is a newer one.
    fn bring_back(m, stop: *mut Stop<'static>, again: bool) {
        let stop = *Box::from_raw(stop);
        if again {
            m.pending = Some(stop);
        }
        0
    }
    fn clean(m, starts: bool) { std::mem::replace(&mut m.is_cleaning, starts).into() }

    // ---------------------------------------------------------------- Loops and patterns

    /// Replaces a value by what a loop over it goes through.
    fn looped(m, at: *mut V) { put(at, Machine::looped(take(at))) }
    /// 0 with an element, 1 at the end, and 2 if it stopped.
    fn next_of(m, from: *const V, at: usize, span: Span, to: *mut V) {
        if let Value::List(items) = &*from
            && let Some(item) = items.get(at)
            && (*m.stops).load(Ordering::Relaxed) == 0
        {
            return put(to, item.clone());
        }
        match m.next_of(&*from, at, span) {
            Ok(Some(item)) => put(to, item),
            Ok(None) => 1,
            Err(stop) => keep(m, Err(stop)) + 1,
        }
    }
    /// The address of the parts of a tuple, `data` or variant, or 0 if it has other ones.
    fn parts_of(m, value: *const V, count: usize) {
        match &*value {
            Value::Tuple(parts) | Value::Data(_, parts) | Value::Enum(_, _, parts) if parts.len() >= count => parts.as_ptr() as u64,
            _ => 0,
        }
    }
    fn items_of(m, value: *const V) { if let Value::List(items) = &*value { items.as_ptr() as u64 } else { 0 } }
    fn has_variant(m, value: *const V, name: usize) {
        let Value::Enum(id, variant, _) = &*value else { return 0 };
        u64::from(matches!(&m.program.types[*id].kind, TypeKindInfo::Enum(all) if all[*variant].0 == m.program.names[name]))
    }
    /// The elements that `..` in a list pattern stands for.
    fn rest(m, value: *const V, before: usize, after: usize, to: *mut V) {
        match &*value {
            Value::List(items) => put(to, Value::list(items[before..items.len() - after].to_vec())),
            _ => 0,
        }
    }
    /// Whether an error has this type.
    fn is_typed(m, value: *const V, ty: usize) {
        let is_trait = |id: usize| matches!(m.program.types[id].kind, TypeKindInfo::Trait(_));
        u64::from(match (&*value, &m.program.tys[ty]) {
            (Value::None, _) => false,
            // Only errors are told apart by type, and those are `data` or enums.
            (Value::Data(id, _) | Value::Enum(id, ..), Ty::Named(wanted) | Ty::Generic(wanted, _)) => id == wanted || is_trait(*wanted),
            (_, Ty::Named(wanted) | Ty::Generic(wanted, _)) => !matches!(m.program.types[*wanted].kind, TypeKindInfo::Data(_) | TypeKindInfo::Enum(_)),
            _ => true,
        })
    }

    // ---------------------------------------------------------------- Tasks

    fn begin_scope(m, to: *mut V) {
        let (open, scope) = m.begin_scope();
        put(to, scope);
        Box::into_raw(Box::new(open)) as u64
    }
    /// Gives how the scope ended, as `code` says how its code did.
    fn end_scope(m, open: *mut OpenScope<'static>, code: u64, span: Span) {
        let result = ended(m, code);
        match m.end_scope(*Box::from_raw(open), result, span) {
            Err(Stop::Break) => code,
            result => code_of(keep(m, result), code),
        }
    }
    fn spawn(m, scope: *const V, function: *const V, at: Span, span: Span, to: *mut V) {
        let result = match &*scope {
            Value::Scope(scope) => m.spawn(scope, &*function, at, span),
            _ => unsupported(span, "this scope"),
        };
        give(m, result, to)
    }
    /// Takes the function.
    fn start(m, scope: *const V, function: *mut V, span: Span, to: *mut V) {
        let result = match &*scope {
            Value::Scope(scope) => m.start(scope, take(function), span),
            _ => unsupported(span, "this scope"),
        };
        give(m, result, to)
    }
    fn start_actor(m, scope: *const V, make: *const V, waiting: *const V, waiting_span: Span, span: Span, to: *mut V) {
        let waiting = if let Some(Value::Int(n)) = maybe(waiting) { Some(*n) } else { None };
        let result = match &*scope {
            Value::Scope(scope) => m.start_actor(scope, &*make, waiting, waiting_span, span),
            _ => unsupported(span, "this scope"),
        };
        give(m, result, to)
    }
    /// Takes the functions. `spans` leads to a place for each.
    fn parallel(m, from: *mut V, count: usize, spans: *const u64, span: Span, to: *mut V) {
        let works: Vec<_> = take_all(from, count).into_iter().enumerate().map(|(i, work)| (work, Span::of(*spans.add(i)))).collect();
        let result = m.parallel(&works, span);
        give(m, result, to)
    }
    /// Takes the elements and the function.
    fn parallel_for(m, items: *mut V, at_once: *const V, work: *mut V, span: Span, at_once_span: Span) {
        let result = m.parallel_for(take(items), maybe(at_once), take(work), span, at_once_span);
        keep(m, result)
    }
    /// 0 if it stopped.
    fn begin_pipeline(m, pipeline: *const V, span: Span) {
        let begun = match &*pipeline {
            Value::Pipeline(pipeline) => m.begin_pipeline(pipeline, true, 1, span),
            _ => unsupported(span, "this loop"),
        };
        let result = match begun {
            Ok((running, Ok(()))) => return Box::into_raw(Box::new(running)) as u64,
            Ok((running, Err(stop))) => match m.end_pipeline(running, Err(stop)) {
                // The `try` before the pipeline covers every step of the loop.
                Err(Stop::Fail(error)) => Err(Stop::Leave(error, span)),
                result => result,
            },
            Err(stop) => Err(stop),
        };
        keep(m, result);
        0
    }
    /// As `next_of`.
    fn next_result(m, running: *const u64, to: *mut V) {
        match m.next_result(&*running.cast()) {
            Ok(Some(item)) => put(to, item),
            Ok(None) => 1,
            Err(stop) => keep(m, Err(stop)) + 1,
        }
    }
    /// As `end_scope`.
    fn end_pipeline(m, running: *mut Running<'static>, code: u64, span: Span) {
        let result = ended(m, code);
        match m.end_pipeline(*Box::from_raw(running), result) {
            Err(Stop::Break) => code,
            Err(Stop::Fail(error)) => keep(m, Err(Stop::Leave(error, span))),
            result => code_of(keep(m, result), code),
        }
    }

    // ---------------------------------------------------------------- Views

    fn enter_view(m, span: Span) {
        m.enter_view(span);
        0
    }
    fn leave_view(m) {
        m.leave_view();
        0
    }
    fn begin_widget(m, widget: usize, span: Span) {
        let result = m.begin_widget(widget, span);
        keep(m, result)
    }
    /// Takes the value.
    fn set_widget(m, param: usize, from: *mut V) {
        m.set_widget(&m.program.names[param], take(from));
        0
    }
    /// Takes the function.
    fn set_handler(m, from: *mut V, is_enter: bool, span: Span) {
        m.set_handler(take(from), is_enter, span);
        0
    }
    fn bind_widget(m, place: *mut V) {
        m.bind_widget(taken_place(place));
        0
    }
    /// Takes the arguments.
    fn set_action(m, id: usize, this: *const V, args: *mut V, count: usize, span: Span) {
        let result = m.set_action(id, (*this).clone(), take_all(args, count), span);
        keep(m, result)
    }
    fn set_no_action(m) {
        m.set_no_action();
        0
    }
    fn fill_widget(m, holds: bool, span: Span) {
        let result = m.fill_widget(holds, span);
        keep(m, result)
    }
    fn end_widget(m, holds: bool) {
        m.end_widget(holds);
        0
    }
    fn drop_widget(m) {
        m.drop_widget();
        0
    }
    /// Takes the place.
    fn bind_name(m, name: usize, place: *mut V) {
        let name = &m.program.names[name];
        m.bind_name(name, taken_place(place));
        0
    }
    fn unbind(m, count: usize) {
        m.unbind(count);
        0
    }
}

fn compare_simple(op: BinaryOp, a: &V, b: &V) -> bool {
    super::compare(op, a, b)
}

fn new_place(root: Root<'static>) -> V {
    Value::Place(Rc::new(Place { root, steps: Vec::new() }))
}
unsafe fn place_at(from: *const V) -> &'static Place<'static> {
    match unsafe { &*from } {
        Value::Place(place) => place,
        _ => unreachable!("a place that is made wrongly"),
    }
}
unsafe fn taken_place(from: *mut V) -> Place<'static> {
    match unsafe { take(from) } {
        Value::Place(place) => Rc::unwrap_or_clone(place),
        _ => unreachable!("a place that is made wrongly"),
    }
}
