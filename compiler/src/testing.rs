//! Runs `test` blocks, and makes up the inputs of those that ask for them.

use crate::ast::*;
use crate::check::{ParamInfo, Program, TypeKindInfo};
use crate::decimal::Decimal;
use crate::diag::{Diag, Span};
use crate::run::{Machine, Stop, bind};
use crate::sources::Sources;
use crate::types::Ty;
use crate::value::*;
use std::sync::Arc;

const CASES: usize = 100;
/// How many simpler inputs to try after a failure.
const MAX_ATTEMPTS: usize = 2000;
const MAX_DEPTH: usize = 4;

pub struct TestResult {
    pub name: String,
    pub failure: Option<Diag>,
}

pub(crate) fn run_tests<'a>(sources: &'a Sources, machine: &mut Machine<'a, '_>) -> Vec<TestResult> {
    let mut results = Vec::new();
    machine.is_test = true;
    for item in sources.modules.iter().flat_map(|m| &m.file.items) {
        if let ItemKind::Test { name, inputs, body } = &item.kind {
            let failure = if inputs.is_empty() { attempt(machine, inputs, &[], body) } else { search(machine, inputs, body) };
            results.push(TestResult { name: name.clone(), failure });
        }
    }
    results
}

/// Runs a test once. Returns what went wrong.
fn attempt<'a>(machine: &mut Machine<'a, '_>, inputs: &'a [Param], values: &[Value<'a>], body: &'a Block) -> Option<Diag> {
    machine.reset();
    let mut env = Env::default();
    for (input, value) in inputs.iter().zip(values) {
        bind(&mut env, &input.name.text, value.clone());
    }
    match machine.block(body, &mut env) {
        Err(stop) => problem(machine, stop, "the test"),
        Ok(_) => None,
    }
}

/// Describes why code stopped, if that is a problem.
pub(crate) fn problem<'a>(machine: &Machine<'a, '_>, stop: Stop<'a>, whose: &str) -> Option<Diag> {
    match stop {
        Stop::Crash(diag) => Some(*diag),
        Stop::Leave(error, span) => Some(Diag::new(span, format!("{whose} failed with {}", machine.show(&error)))),
        Stop::Fail(error) => Some(Diag::new(Span::default(), format!("{whose} failed with {}", machine.show(&error)))),
        Stop::Return(_) | Stop::Again(_) | Stop::Break | Stop::Continue | Stop::Cancel => None,
    }
}

/// Runs a test with many inputs. After a failure, looks for the simplest inputs that fail in the same place.
fn search<'a>(machine: &mut Machine<'a, '_>, inputs: &'a [Param], body: &'a Block) -> Option<Diag> {
    let program = machine.program;
    let mut maker = Maker { program, state: 0x9E37_79B9_7F4A_7C15, stuck: None, hints: Vec::new() };
    let types: Vec<&'a Ty> = inputs.iter().filter_map(|p| program.notes.get(&p.ty.span)).collect();
    let was_quiet = std::mem::replace(&mut machine.quiet, true);
    let mut found = None;
    for case in 0..CASES {
        // The first case uses the simplest values, and later ones grow.
        let values: Option<Vec<Value<'a>>> = types.iter().map(|ty| maker.value(machine, ty, case, 0).and_then(|v| machine.tidy(v, inputs[0].ty.span).ok())).collect();
        let Some(values) = values.filter(|v| v.len() == inputs.len()) else {
            let message = maker.stuck.as_ref().map_or("inputs of this type cannot be made up".into(), |name| format!("no `{name}` was found that keeps its rules"));
            found = Some(Diag::new(inputs[0].ty.span, message));
            break;
        };
        if let Some(failure) = attempt(machine, inputs, &values, body) {
            found = Some(simplify(machine, inputs, values, failure, body));
            break;
        }
    }
    machine.quiet = was_quiet;
    found
}

fn simplify<'a>(machine: &mut Machine<'a, '_>, inputs: &'a [Param], mut values: Vec<Value<'a>>, mut failure: Diag, body: &'a Block) -> Diag {
    let mut attempts = 0;
    'again: loop {
        for i in 0..values.len() {
            for simpler in simpler(&values[i]) {
                if !matches!(machine.broken_inside(&simpler), Ok(None)) {
                    continue;
                }
                attempts += 1;
                if attempts > MAX_ATTEMPTS {
                    break 'again;
                }
                let old = std::mem::replace(&mut values[i], simpler);
                match attempt(machine, inputs, &values, body) {
                    Some(new) if new.span == failure.span => {
                        failure = new;
                        continue 'again;
                    }
                    _ => values[i] = old,
                }
            }
        }
        break;
    }
    let shown: Vec<String> =
        inputs.iter().zip(&values).map(|(p, v)| format!("{} = {}", p.name.text, show(machine.program, v, true))).collect();
    let inputs = format!("it fails when {}", shown.join(" and "));
    let help = match failure.help.take() {
        Some(help) => format!("{inputs}; {help}"),
        None => inputs,
    };
    failure.help(help)
}

/// How often it tries to make a value that keeps its rules.
const MAX_TRIES: usize = 500;

struct Maker<'a> {
    program: &'a Program<'a>,
    state: u64,
    /// A type for which no value was found that keeps its rules.
    stuck: Option<String>,
    /// The numbers in the rules of the value being made, which say where to look.
    hints: Vec<i128>,
}

impl<'a> Maker<'a> {
    /// The same numbers every time, so a failing test fails again.
    fn next(&mut self) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        self.state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n.max(1)
    }

    /// A whole number in a range: often small or at the edge, where mistakes are.
    fn whole(&mut self, low: i128, high: i128, size: usize) -> i128 {
        if let Some(hint) = self.hinted(size) {
            return hint.clamp(low, high);
        }
        let small = self.below(2 * size + 1) as i128 - size as i128;
        let picked = match self.below(8) {
            _ if size == 0 => 0,
            0 => low + self.below(2) as i128,
            1 => high - self.below(2) as i128,
            2 => (i128::from(self.next()) << 32 ^ i128::from(self.next())).rem_euclid(high - low + 1) + low,
            _ => small,
        };
        picked.clamp(low, high)
    }

    /// Often a number next to, between or beyond the numbers in the rules.
    fn hinted(&mut self, size: usize) -> Option<i128> {
        if self.hints.is_empty() {
            return None;
        }
        let (i, j) = (self.below(self.hints.len()), self.below(self.hints.len()));
        let (a, b) = (self.hints[i], self.hints[j]);
        let (low, high) = match self.below(4) {
            0 => return None,
            1 => (a - 1, a + 1),
            2 => (a.min(b), a.max(b)),
            _ => (a - size as i128, a + size as i128),
        };
        Some(low + i128::from(self.next() >> 1).rem_euclid(high - low + 1))
    }

    fn char(&mut self) -> char {
        const ODD: &[char] = &[' ', '\n', '"', '\\', '{', ',', '0', '-', 'é', 'ß', 'İ', '漢', '🙂'];
        match self.below(4) {
            0 => ODD[self.below(ODD.len())],
            _ => (b'a' + self.below(26) as u8) as char,
        }
    }

    fn value(&mut self, machine: &mut Machine<'a, '_>, ty: &Ty, size: usize, depth: usize) -> Option<Value<'a>> {
        // Deep inside a value, lists and optionals are empty, so that types which contain themselves end.
        let length = if depth >= MAX_DEPTH { 0 } else { self.below(size.min(12) + 1) };
        Some(match ty {
            Ty::Int => Value::Int(self.whole(i64::MIN.into(), i64::MAX.into(), size) as i64),
            Ty::Sized(name) => {
                let (low, high) = sized_range(name);
                Value::Sized(name, self.whole(low, high, size))
            }
            Ty::Float if let Some(hint) = self.hinted(size) => Value::Float(hint as f64),
            Ty::Decimal if let Some(hint) = self.hinted(size) => Value::Decimal(Decimal::whole(hint)),
            Ty::Float => {
                let edges = [0.0, -0.0, 0.1, 1e300, -1e300, 1e-300, f64::MAX];
                match self.below(4) {
                    0 if size > 0 => Value::Float(edges[self.below(edges.len())]),
                    _ => Value::Float(self.whole(-1_000_000, 1_000_000, size) as f64 / 4.0),
                }
            }
            Ty::Bool => Value::Bool(size > 0 && self.below(2) == 1),
            Ty::Decimal => {
                let digits = self.whole(-100_000_000_000, 100_000_000_000, size * 10);
                Value::Decimal(Decimal::new(digits, self.below(5) as u32).unwrap_or_default())
            },
            Ty::Date => {
                let near = to_days(2000, 1, 1) + self.below(size * 400 + 1) as i64;
                Value::Date(if size > 0 && self.below(8) == 0 { [*DAYS.start(), *DAYS.end()][self.below(2)] } else { near })
            }
            Ty::Duration => Value::Duration(self.whole(-100_000, 100_000, size) as i64 * crate::time::SECOND / 4),
            Ty::Instant => Value::Instant(crate::time::near() + self.whole(-1_000_000, 1_000_000, size * 10) as i64 * crate::time::SECOND),
            Ty::Char => Value::Char(self.char()),
            Ty::Str => Value::text((0..self.below(size.min(20) + 1)).map(|_| self.char()).collect::<String>()),
            Ty::List(inner) => Value::list((0..length).map(|_| self.value(machine, inner, size, depth + 1)).collect::<Option<_>>()?),
            Ty::Map(key, value) => {
                let mut map = Table::default();
                for _ in 0..length {
                    map.set(self.value(machine, key, size, depth + 1)?, self.value(machine, value, size, depth + 1)?);
                }
                Value::Map(Arc::new(map))
            }
            Ty::Set(inner) => Value::set((0..length).map(|_| self.value(machine, inner, size, depth + 1)).collect::<Option<Vec<_>>>()?),
            Ty::Named(crate::check::BIT_SET) => stored_as(crate::check::BIT_SET, (0..length).map(|_| Value::Int(self.below(size * 2 + 1) as i64)).collect()),
            Ty::Generic(crate::check::GRID, args) => {
                let columns = self.below(4);
                let mut items = vec![Value::Int(length as i64), Value::Int(columns as i64)];
                for _ in 0..length * columns {
                    items.push(self.value(machine, &args[0], size, depth + 1)?);
                }
                Value::Ordered(crate::check::GRID, parts(items))
            }
            Ty::Generic(id, args) if crate::check::collection_name(*id).is_some() => {
                let key = args.first()?;
                let mut items = Vec::new();
                for _ in 0..length {
                    let first = self.value(machine, key, size, depth + 1)?;
                    items.push(match args.get(1) {
                        Some(value) => Value::Entry(Arc::new((first, self.value(machine, value, size, depth + 1)?))),
                        None => first,
                    });
                }
                // `Machine::tidy` puts them in order.
                match *id {
                    crate::check::HASH_MAP => Value::Map(Arc::new(Table::of(items.into_iter().filter_map(|v| if let Value::Entry(e) = v { Some((*e).clone()) } else { None })))),
                    crate::check::HASH_SET => Value::set(items),
                    id => stored_as(id, items),
                }
            }
            Ty::Optional(inner) => {
                if length == 0 || self.below(4) == 0 { Value::None } else { self.value(machine, inner, size, depth + 1)? }
            }
            Ty::Tuple(types) => Value::Tuple(parts(types.iter().map(|t| self.value(machine, t, size, depth + 1)).collect::<Option<_>>()?)),
            Ty::Named(id) | Ty::Generic(id, _) => match &self.program.types[*id].kind {
                TypeKindInfo::Distinct(base) => Value::Distinct(*id, Arc::new(self.value(machine, base, size, depth)?)),
                TypeKindInfo::Data(fields) if self.program.data_rules.contains_key(id) => {
                    let fields = self.program.types[*id].filled(fields, ty.args());
                    // Larger and larger values, until one keeps the rules.
                    let mut hints = Vec::new();
                    self.program.data_rules[id].iter().for_each(|(_, condition)| numbers_in(condition, &mut hints));
                    for attempt in 0..MAX_TRIES {
                        // The first ones are as simple as they can be.
                        let outer = std::mem::replace(&mut self.hints, if attempt > 0 { hints.clone() } else { Vec::new() });
                        let fields = self.fields(machine, &fields, size + attempt * attempt, depth);
                        self.hints = outer;
                        let made = Value::Data(*id, parts(fields?));
                        if let Ok(made) = machine.tidy(made, Span::default())
                            && matches!(machine.broken_inside(&made), Ok(None))
                        {
                            return Some(made);
                        }
                    }
                    self.stuck.get_or_insert(self.program.types[*id].name.clone());
                    return None;
                }
                TypeKindInfo::Data(fields) => Value::Data(*id, parts(self.fields(machine, &self.program.types[*id].filled(fields, ty.args()), size, depth)?)),
                TypeKindInfo::Enum(variants) => {
                    let plain: Vec<usize> = (0..variants.len()).filter(|i| variants[*i].1.is_empty()).collect();
                    let index = if depth >= MAX_DEPTH && !plain.is_empty() {
                        plain[self.below(plain.len())]
                    } else {
                        self.below(variants.len())
                    };
                    Value::Enum(*id, index, parts(self.fields(machine, &self.program.types[*id].filled(&variants[index].1, ty.args()), size, depth)?))
                }
                _ => return None,
            },
            _ => return None,
        })
    }

    fn fields(&mut self, machine: &mut Machine<'a, '_>, fields: &[ParamInfo], size: usize, depth: usize) -> Option<Vec<Value<'a>>> {
        // A type that always contains itself has no end.
        if depth > MAX_DEPTH * 8 {
            return None;
        }
        fields.iter().map(|f| self.value(machine, &f.ty, size, depth + 1)).collect()
    }
}

/// The whole numbers in a condition.
fn numbers_in(expr: &Expr, out: &mut Vec<i128>) {
    match &expr.kind {
        ExprKind::Int(text) => {
            // Also for `-5`, which is a `-` and a 5.
            if let Ok(n) = text.parse::<i64>() {
                out.extend([i128::from(n), -i128::from(n)]);
            }
        }
        ExprKind::Binary { left, right, .. } => [left, right].into_iter().for_each(|e| numbers_in(e, out)),
        ExprKind::Unary { value, .. } => numbers_in(value, out),
        ExprKind::Call { function, args, .. } => {
            numbers_in(function, out);
            args.iter().for_each(|a| numbers_in(&a.value, out));
        }
        ExprKind::Member { object, .. } => numbers_in(object, out),
        ExprKind::Range { start, end, .. } => [start, end].into_iter().flatten().for_each(|e| numbers_in(e, out)),
        _ => {}
    }
}

/// Simpler values of the same type, the simplest first.
fn simpler<'a>(value: &Value<'a>) -> Vec<Value<'a>> {
    let whole = |n: i128| -> Vec<i128> {
        let mut out = Vec::new();
        if n != 0 {
            out.push(0);
            // Steps from half the distance down to one.
            let mut step = n / 2;
            while step != 0 {
                out.push(n - step);
                step /= 2;
            }
            if n < 0 && n > i128::MIN {
                out.push(-n);
            }
        }
        out
    };
    let within = |all: &Arc<Parts<'a>>| -> Vec<Arc<Parts<'a>>> {
        let mut out = Vec::new();
        for (i, part) in all.iter().enumerate() {
            for part in simpler(part) {
                let mut changed = all.clone();
                Arc::make_mut(&mut changed)[i] = part;
                out.push(changed);
            }
        }
        out
    };
    match value {
        Value::Bool(true) => vec![Value::Bool(false)],
        Value::Int(n) => whole((*n).into()).into_iter().filter_map(|n| n.try_into().ok()).map(Value::Int).collect(),
        Value::Sized(name, n) => {
            let (low, high) = sized_range(name);
            whole(*n).into_iter().filter(|n| (low..=high).contains(n)).map(|n| Value::Sized(name, n)).collect()
        }
        Value::Decimal(n) if n.is_whole() => {
            let near = [n.divide(Decimal::whole(2), 1).map(|n| n.cut(0)), n.subtract(Decimal::whole(if *n < Decimal::default() { -1 } else { 1 }))];
            let steps = [Some(Decimal::default())].into_iter().chain(near).flatten();
            steps.filter(|step| step != n && *n != Decimal::default()).map(Value::Decimal).collect()
        }
        // Fewer decimals are simpler.
        Value::Decimal(n) => (0..Decimal::MAX_DECIMALS).map(|d| n.cut(d)).take_while(|step| step != n).map(Value::Decimal).collect(),
        Value::Float(n) if *n != 0.0 => {
            let mut out = vec![Value::Float(0.0)];
            if n.fract() != 0.0 {
                out.push(Value::Float(n.trunc()));
            }
            if n.abs() >= 2.0 {
                out.push(Value::Float((n / 2.0).trunc()));
                out.push(Value::Float(n - n.signum()));
            }
            out.retain(|v| v != value);
            out
        }
        Value::Date(days) => {
            let start = to_days(2000, 1, 1);
            let steps = whole((days - start).into());
            steps.into_iter().map(|n| start + n as i64).filter(|d| DAYS.contains(d)).map(Value::Date).collect()
        }
        Value::Duration(n) => whole((*n).into()).into_iter().map(|n| Value::Duration(n as i64)).collect(),
        Value::Instant(n) => {
            let start = crate::time::near();
            whole((n - start).into()).into_iter().map(|n| Value::Instant(start + n as i64)).collect()
        }
        Value::Char(c) if *c != 'a' => vec![Value::Char('a')],
        Value::Str(text) if !text.is_empty() => {
            let chars: Vec<char> = text.chars().collect();
            let mut out = vec![Value::text("")];
            for i in 0..chars.len() {
                let mut rest = chars.clone();
                rest.remove(i);
                out.push(Value::text(rest.into_iter().collect::<String>()));
            }
            for i in (0..chars.len()).filter(|i| chars[*i] != 'a') {
                let mut plain = chars.clone();
                plain[i] = 'a';
                out.push(Value::text(plain.into_iter().collect::<String>()));
            }
            out
        }
        Value::List(items) if !items.is_empty() => {
            let mut out = vec![Value::list(Vec::new())];
            for i in 0..items.len() {
                let mut rest = items.clone();
                Arc::make_mut(&mut rest).remove(i);
                out.push(Value::List(rest));
            }
            out.extend(within(items).into_iter().map(Value::List));
            out
        }
        Value::Map(map) => {
            let without = |(key, _): &(Value<'a>, Value<'a>)| {
                let mut rest = map.clone();
                Arc::make_mut(&mut rest).remove(key);
                Value::Map(rest)
            };
            map.entries().map(without).collect()
        }
        Value::Set(items) if !items.is_empty() => {
            let all: Vec<Value<'a>> = items.keys().cloned().collect();
            let mut out = vec![Value::set([])];
            for i in 0..all.len() {
                let mut rest = all.clone();
                rest.remove(i);
                out.push(Value::set(rest));
            }
            for changed in within(&parts(all)) {
                let changed = Value::set(changed.iter().cloned());
                // An element that became like another one is gone, which was tried above.
                if matches!(&changed, Value::Set(set) if set.len() == items.len()) {
                    out.push(changed);
                }
            }
            out
        }
        Value::Tuple(parts) => within(parts).into_iter().map(Value::Tuple).collect(),
        Value::Data(id, parts) => within(parts).into_iter().map(|p| Value::Data(*id, p)).collect(),
        Value::Enum(id, variant, parts) => within(parts).into_iter().map(|p| Value::Enum(*id, *variant, p)).collect(),
        Value::Distinct(id, inner) => simpler(inner).into_iter().map(|v| Value::Distinct(*id, Arc::new(v))).collect(),
        _ => Vec::new(),
    }
}
