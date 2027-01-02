//! Runs pipelines, whose stages work at the same time, and `parallel_map`, which is a pipeline with one stage.
//!
//! Every stage has one or more workers, and each is a parallel task. A belt carries the results of one stage to the next.
//! Each result has the number of the item that it came from, so that a belt can give them out in order.

use super::parallel::Guard;
use super::turns::Wait;
use super::*;
use crate::tasks::{Halt, Outcome, Parcel, ReceiverEnd};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

/// The most items that a stage can work on at a time. Each one needs a thread.
const MAX_AT_ONCE: i64 = 1000;

/// What a pipeline will do. Nothing of it happens before its end is called.
pub(crate) struct Pipeline<'a> {
    /// A list or a receiver.
    source: Value<'a>,
    steps: Vec<Step<'a>>,
}

#[derive(Clone)]
struct Step<'a> {
    kind: StepKind<'a>,
    /// `Void` if the kind needs none.
    function: Value<'a>,
    at_once: usize,
    /// How many results can wait for the next stage.
    waiting: usize,
}

#[derive(Clone)]
enum StepKind<'a> {
    /// The function gives the next item, or none.
    One,
    /// It gives a list of them.
    Many,
    /// It says whether the item goes on.
    Keep,
    /// It gives nothing.
    Do,
    /// It takes a total, which starts as this, and an item, and gives the new total. Items that are handed out together
    /// give one result.
    Fold(Value<'a>),
    /// It also gets and gives what the stage remembers, which starts as this.
    With(Value<'a>),
    /// Makes lists of this many items.
    Batch(usize),
}

/// Where a stage gets its items.
enum Feed<'a> {
    /// Gives out this many at a time, and knows which is next.
    List { items: Parcel<'a>, chunk: usize, next: Mutex<usize> },
    /// Knows how many it has given out.
    Receiver(Arc<ReceiverEnd<'a>>, Mutex<u64>),
    Belt(Belt<'a>),
}

/// Carries results from one stage to the next.
struct Belt<'a> {
    line: Mutex<Line<'a>>,
    room: u64,
    is_ordered: bool,
}

struct Line<'a> {
    /// Results by their number. Those of one number belong together, and there can be none, but then it is not the first.
    waiting: BTreeMap<u64, VecDeque<Parcel<'a>>>,
    /// The lowest number that is not used up, if the belt keeps the order.
    next: u64,
    /// How many items it has given out.
    taken: u64,
    /// Workers that may still add something.
    makers: usize,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// These are for use in `Machine::wait`, so they change something only if they give something.
impl<'a> Belt<'a> {
    /// The next item and its number. Gives `Some(None)` if there will be no more.
    fn take(&self) -> Option<Option<(u64, Parcel<'a>)>> {
        let mut line = locked(&self.line);
        let first = if self.is_ordered { Some(line.next) } else { line.waiting.keys().next().copied() };
        let Some((number, results)) = first.and_then(|n| line.waiting.get_mut(&n).map(|r| (n, r))) else {
            return (line.makers == 0).then_some(None);
        };
        let item = results.pop_front()?;
        if results.is_empty() {
            line.waiting.remove(&number);
            line.next += 1;
            self.skip(&mut line);
        }
        line.taken += 1;
        Some(Some((line.taken - 1, item)))
    }

    /// Adds the results for an item if there is room. There always is for the lowest number, so a belt never blocks for ever.
    fn put(&self, number: u64, results: &mut VecDeque<Parcel<'a>>) -> Option<()> {
        let mut line = locked(&self.line);
        if self.is_ordered {
            if number >= line.next.saturating_add(self.room) {
                return None;
            }
        } else if results.is_empty() {
            return Some(());
        } else if line.waiting.len() as u64 >= self.room {
            return None;
        }
        line.waiting.insert(number, std::mem::take(results));
        self.skip(&mut line);
        Some(())
    }

    /// Passes over numbers without results.
    fn skip(&self, line: &mut Line<'a>) {
        while self.is_ordered && line.waiting.get(&line.next).is_some_and(|r| r.is_empty()) {
            line.waiting.remove(&line.next);
            line.next += 1;
        }
    }
}

/// A pipeline whose stages are at work.
pub(super) struct Running<'a> {
    scope: Arc<Scope<'a>>,
    guard: Guard<'a>,
    /// What said when to stop outside it.
    outer: Arc<Token>,
    /// Where the results of the last stage are.
    feed: Arc<Feed<'a>>,
    span: Span,
}

impl<'a> Pipeline<'a> {
    pub fn from(source: Value<'a>) -> Value<'a> {
        Value::Pipeline(Rc::new(Pipeline { source, steps: Vec::new() }))
    }
}

impl<'a> Machine<'a, '_> {
    /// `.stage(...)` and so on, which give a longer pipeline, and the ends, which run it.
    pub fn call_pipeline(&mut self, pipeline: &Pipeline<'a>, name: &str, args: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        let mut args = args.into_iter();
        let mut next = || args.next().unwrap_or(Value::Void);
        let (first, second, third) = (next(), next(), next());
        let count = |value: &Value<'a>, what: &str, most: i64| match value {
            Value::Int(n) if (1..=most).contains(n) => Ok(*n as usize),
            Value::Int(n) => crash(span, format!("{what} is from 1 to {most}, and this is {n}")),
            _ => unsupported(span, "this number"),
        };
        let at_once = |value: &Value<'a>| count(value, "`at_once`", MAX_AT_ONCE);
        let waiting = |value: &Value<'a>| count(value, "`waiting`", 1_000_000);
        let step = match name {
            "stage" => Step { kind: StepKind::One, function: first, at_once: at_once(&second)?, waiting: waiting(&third)? },
            "stage_many" => Step { kind: StepKind::Many, function: first, at_once: at_once(&second)?, waiting: waiting(&third)? },
            "stage_with" => Step { kind: StepKind::With(first), function: second, at_once: 1, waiting: waiting(&third)? },
            "batch" => {
                let size = count(&first, "the size of a batch", i64::MAX)?;
                Step { kind: StepKind::Batch(size), function: Value::Void, at_once: 1, waiting: waiting(&second)? }
            }
            "run" => {
                let mut all = Vec::new();
                self.run_pipeline(pipeline, first.is_true(), 1, span, &mut |_, item| {
                    all.push(item);
                    Ok(())
                })?;
                return Ok(Value::list(all));
            }
            "each" => {
                self.run_pipeline(pipeline, second.is_true(), 1, span, &mut |machine, item| {
                    machine.call_value(&first, vec![item], span).map(|_| ())
                })?;
                return Ok(Value::Void);
            }
            _ => return crash(span, format!("`{name}` is not in the library; this is a bug in Sorrel")),
        };
        let mut steps = pipeline.steps.clone();
        steps.push(step);
        Ok(Value::Pipeline(Rc::new(Pipeline { source: pipeline.source.clone(), steps })))
    }

    fn cores_or(&self, at_once: &Value<'a>, span: Span) -> Eval<'a, usize> {
        match at_once {
            Value::Int(n) if (1..=MAX_AT_ONCE).contains(n) => Ok(*n as usize),
            Value::Int(n) => crash(span, format!("`at_once` is from 1 to {MAX_AT_ONCE}, and this is {n}")),
            _ => Ok(self.hub.cores()),
        }
    }

    /// Does one kind of work on every element, and gives the results in order.
    fn in_parallel(&mut self, source: Value<'a>, kind: StepKind<'a>, function: Value<'a>, at_once: usize, span: Span) -> Eval<'a, Vec<Value<'a>>> {
        // Handing out each of many small items by itself would take longer than the work.
        let chunk = if let Value::List(items) = &source { (items.len() / (at_once * 16)).clamp(1, 1024) } else { 1 };
        let pipeline = Pipeline { source, steps: vec![Step { kind, function, at_once, waiting: usize::MAX / 2 }] };
        let mut all = Vec::new();
        self.run_pipeline(&pipeline, true, chunk, span, &mut |_, item| {
            all.push(item);
            Ok(())
        })?;
        Ok(all)
    }

    /// `parallel_map` and so on.
    pub fn parallel_list(&mut self, items: Arc<Parts<'a>>, name: &str, args: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        let at_once = self.cores_or(args.last().unwrap_or(&Value::None), span)?;
        let mut args = args.into_iter();
        let mut next = || args.next().unwrap_or(Value::Void);
        let list = Value::List(items.clone());
        Ok(match name {
            "parallel_map" => Value::list(self.in_parallel(list, StepKind::One, next(), at_once, span)?),
            "parallel_filter" => Value::list(self.in_parallel(list, StepKind::Keep, next(), at_once, span)?),
            "parallel_sort_by" => {
                let keys = self.in_parallel(list, StepKind::One, next(), at_once, span)?;
                let keyed: Vec<_> = keys.into_iter().zip(items.iter().cloned()).collect();
                Value::list(self.sort_keyed(keyed, false, span)?)
            }
            "parallel_fold" => {
                let (start, step, combine) = (next(), next(), next());
                let mut folded = self.in_parallel(list, StepKind::Fold(start.clone()), step, at_once, span)?.into_iter();
                let mut total = folded.next().unwrap_or(start);
                for part in folded {
                    total = self.call_value(&combine, vec![total, part], span)?;
                }
                total
            }
            _ => return crash(span, format!("`{name}` is not in the library; this is a bug in Sorrel")),
        })
    }

    /// `parallel for`. The errors of its body leave the function around it.
    pub(super) fn parallel_for(&mut self, items: Value<'a>, at_once: Option<&Value<'a>>, work: Value<'a>, span: Span, at_once_span: Span) -> Eval<'a, ()> {
        let source = match items {
            Value::Range(range) => {
                let Ok(count) = usize::try_from(range.count) else { return crash(span, "this range is too long") };
                Value::list((0..count).map(|i| Value::Int(range.at(i as i128))).collect())
            }
            Value::Set(set) => Value::list(set.keys().cloned().collect()),
            Value::Ordered(kind, items) => Value::list(crate::value::in_order(kind, &items)),
            source => source,
        };
        let at_once = match at_once {
            Some(count) => self.cores_or(count, at_once_span)?,
            None => self.hub.cores(),
        };
        match self.in_parallel(source, StepKind::Do, work, at_once, span) {
            Ok(_) => Ok(()),
            Err(Stop::Fail(error)) => Err(Stop::Leave(error, span)),
            Err(stop) => Err(stop),
        }
    }

    /// Runs all stages, and gives `take` each result.
    fn run_pipeline(
        &mut self,
        pipeline: &Pipeline<'a>,
        is_ordered: bool,
        chunk: usize,
        span: Span,
        take: &mut dyn FnMut(&mut Self, Value<'a>) -> Eval<'a, ()>,
    ) -> Eval<'a, ()> {
        let (running, started) = self.begin_pipeline(pipeline, is_ordered, chunk, span)?;
        let result = started.and_then(|()| {
            while let Some((_, items)) = self.next_items(&running.feed, span)? {
                for item in items {
                    take(self, item)?;
                }
            }
            Ok(())
        });
        self.end_pipeline(running, result)
    }

    /// Starts all stages. Even if that fails, `end_pipeline` has to follow.
    pub(super) fn begin_pipeline(&mut self, pipeline: &Pipeline<'a>, is_ordered: bool, chunk: usize, span: Span) -> Eval<'a, (Running<'a>, Eval<'a, ()>)> {
        let lost = "this uses a value that belongs to one task; this is a bug in Sorrel";
        let mut most = usize::MAX;
        let mut feed = Arc::new(match &pipeline.source {
            Value::List(items) => {
                most = items.len().div_ceil(chunk).max(1);
                let Some(items) = Parcel::pack(&pipeline.source) else { return crash(span, lost) };
                Feed::List { items, chunk, next: Mutex::new(0) }
            }
            Value::Receiver(end) => Feed::Receiver(end.clone(), Mutex::new(0)),
            _ => return unsupported(span, "this source"),
        });
        let scope = Scope::new(self.hub.clone(), self.token.clone(), true);
        let guard = Guard(scope.clone());
        let outer = std::mem::replace(&mut self.token, scope.token.clone());
        let started = (|| {
            for (i, step) in pipeline.steps.iter().enumerate() {
                // More workers than items in a list would have nothing to do.
                let makers = if i == 0 { step.at_once.min(most) } else { step.at_once };
                let line = Line { waiting: BTreeMap::new(), next: 0, taken: 0, makers };
                let is_last = i + 1 == pipeline.steps.len();
                // Workers that overtake a slow one can finish what they have.
                let belt = Belt { line: Mutex::new(line), room: (step.waiting + makers - 1) as u64, is_ordered: is_ordered || !is_last };
                let to = Arc::new(Feed::Belt(belt));
                for _ in 0..makers {
                    let (Some(function), start) = (Parcel::pack(&step.function), if let StepKind::With(start) | StepKind::Fold(start) = &step.kind { Parcel::pack(start) } else { None }) else {
                        return crash(span, lost);
                    };
                    let kind = match &step.kind {
                        StepKind::One => Work::One,
                        StepKind::Many => Work::Many,
                        StepKind::Keep => Work::Keep,
                        StepKind::Batch(size) => Work::Batch(*size),
                        StepKind::Do => Work::Do,
                        StepKind::With(_) | StepKind::Fold(_) => match start {
                            Some(start) if matches!(step.kind, StepKind::Fold(_)) => Work::Fold(start),
                            Some(start) => Work::With(start),
                            None => return crash(span, lost),
                        },
                    };
                    let (from, to) = (feed.clone(), to.clone());
                    if self.start_work(&scope, span, move |machine| machine.work(kind, &function, &from, &to, span)).is_none() {
                        return crash(span, "this pipeline has ended; this is a bug in Sorrel");
                    }
                }
                feed = to;
            }
            Ok(())
        })();
        Ok((Running { scope, guard, outer, feed, span }, started))
    }

    /// The next result of a pipeline that hands out items one by one.
    pub(super) fn next_result(&mut self, running: &Running<'a>) -> Eval<'a, Option<Value<'a>>> {
        Ok(self.next_items(&running.feed, running.span)?.and_then(|(_, items)| items.into_iter().next()))
    }

    /// Ends all stages. `result` is how the code that used the results ended.
    pub(super) fn end_pipeline(&mut self, running: Running<'a>, result: Eval<'a, ()>) -> Eval<'a, ()> {
        let Running { scope, guard, outer, span, feed: _feed } = running;
        self.token = outer;
        if result.is_err() {
            scope.cancel();
        }
        let trouble = self.finish_scope(&scope);
        drop(guard);
        match (trouble.as_deref(), result) {
            (_, Err(stop @ Stop::Crash(_))) => Err(stop),
            (Some(Outcome::Crashed(diag)), _) => {
                let mut diag = diag.clone();
                if diag.span == Span::default() {
                    diag.span = span;
                }
                Err(Stop::Crash(diag))
            }
            _ if !self.is_cleaning && self.token.is_cancelled() => Err(Stop::Cancel),
            (Some(Outcome::Failed(error, _)), _) => Err(Stop::Fail(error.unpack())),
            (_, result) => result,
        }
    }

    /// What a worker of a stage does, until there are no more items.
    fn work(&mut self, kind: Work<'a>, function: &Parcel<'a>, from: &Feed<'a>, to: &Feed<'a>, span: Span) -> Eval<'a> {
        let Feed::Belt(to) = to else { return unsupported(span, "this pipeline") };
        let function = function.unpack();
        let mut state = if let Work::With(start) = &kind { start.unpack() } else { Value::Void };
        let (mut batch, mut batches) = (Vec::new(), 0);
        while let Some((number, items)) = self.next_items(from, span)? {
            let mut results = VecDeque::new();
            if let Work::Fold(start) = &kind {
                state = start.unpack();
            }
            for item in items {
                match &kind {
                    Work::One => results.extend(Some(self.call_value(&function, vec![item], span)?).filter(|v| !v.is_none())),
                    Work::Many => match self.call_value(&function, vec![item], span)? {
                        Value::List(all) => results.extend(all.iter().cloned()),
                        _ => return unsupported(span, "the result of this stage"),
                    },
                    Work::Keep => {
                        if self.call_value(&function, vec![item.clone()], span)?.is_true() {
                            results.push_back(item);
                        }
                    }
                    Work::Do => {
                        self.call_value(&function, vec![item], span)?;
                    }
                    Work::Fold(_) => {
                        let total = std::mem::replace(&mut state, Value::Void);
                        state = self.call_value(&function, vec![total, item], span)?;
                    }
                    Work::With(_) => match self.call_value(&function, vec![std::mem::replace(&mut state, Value::Void), item], span)? {
                        Value::Tuple(pair) if pair.len() == 2 => {
                            state = pair[0].clone();
                            results.extend(Some(pair[1].clone()).filter(|v| !v.is_none()));
                        }
                        _ => return unsupported(span, "the result of this stage"),
                    },
                    Work::Batch(size) => {
                        batch.push(item);
                        if batch.len() == *size {
                            self.put(to, batches, [Value::list(std::mem::take(&mut batch))].into(), span)?;
                            batches += 1;
                        }
                    }
                }
            }
            if let Work::Fold(_) = kind {
                results.push_back(std::mem::replace(&mut state, Value::Void));
            }
            if !matches!(kind, Work::Batch(_)) {
                self.put(to, number, results, span)?;
            }
        }
        if !batch.is_empty() {
            self.put(to, batches, [Value::list(batch)].into(), span)?;
        }
        self.hub.look(|| {
            locked(&to.line).makers -= 1;
            Some(())
        });
        Ok(Value::Void)
    }

    fn put(&mut self, belt: &Belt<'a>, number: u64, results: VecDeque<Value<'a>>, span: Span) -> Eval<'a, ()> {
        let Some(mut results) = results.iter().map(Parcel::pack).collect::<Option<VecDeque<_>>>() else {
            return crash(span, "this result belongs to one task; this is a bug in Sorrel");
        };
        match self.wait(Wait::Tasks, |_| belt.put(number, &mut results)) {
            Ok(()) => Ok(()),
            Err(halt) => self.halted(halt, span),
        }
    }

    /// The next items for a stage and their number, or `None` after the last. There are several only for `chunk`.
    fn next_items(&mut self, feed: &Feed<'a>, span: Span) -> Eval<'a, Option<(u64, Vec<Value<'a>>)>> {
        let found: Result<Option<(u64, Parcel<'a>)>, Halt> = match feed {
            Feed::List { items, chunk, next } => {
                self.go_on()?;
                let Value::List(items) = items.unpack() else { return unsupported(span, "this source") };
                let start = {
                    let mut next = locked(next);
                    let start = *next;
                    *next = (start + chunk).min(items.len());
                    start
                };
                let chosen = &items[start..(start + chunk).min(items.len())];
                return Ok((!chosen.is_empty()).then(|| ((start / chunk) as u64, chosen.to_vec())));
            }
            // Which worker gets which value is settled only afterwards, but each number is still used once.
            Feed::Receiver(end, given) if end.source().is_some() => self.next_parcel(end).map(|item| {
                let mut given = locked(given);
                *given += u64::from(item.is_some());
                item.map(|item| (*given - 1, item))
            }),
            Feed::Receiver(end, given) => self.wait(Wait::Tasks, |_| {
                let item = end.receive()?;
                let mut given = locked(given);
                *given += 1;
                Some(item.map(|item| (*given - 1, item)))
            }),
            Feed::Belt(belt) => self.wait(Wait::Tasks, |_| belt.take()),
        };
        match found {
            Ok(item) => Ok(item.map(|(number, item)| (number, vec![item.unpack()]))),
            Err(halt) => self.halted(halt, span),
        }
    }

    /// `parallel (a, b)`: runs each as a task, and gives all results.
    pub(super) fn parallel(&mut self, works: &[(Value<'a>, Span)], span: Span) -> Eval<'a> {
        let scope = Scope::new(self.hub.clone(), self.token.clone(), true);
        let guard = Guard(scope.clone());
        let outer = std::mem::replace(&mut self.token, scope.token.clone());
        let result = (|| {
            let mut tasks = Vec::new();
            for (work, at) in works {
                tasks.push(self.spawn(&scope, work, *at, span)?);
            }
            let mut results = Vec::new();
            for task in &tasks {
                let Value::Task(task) = task else { return unsupported(span, "this") };
                results.push(self.call_task(task, "join", span)?);
            }
            // Without results, this is a statement.
            Ok(if results.iter().all(|r| matches!(r, Value::Void)) { Value::Void } else { Value::Tuple(parts(results)) })
        })();
        self.token = outer;
        if result.is_err() {
            scope.cancel();
        }
        let trouble = self.finish_scope(&scope);
        drop(guard);
        match (trouble.as_deref(), result) {
            (Some(Outcome::Crashed(diag)), _) => Err(Stop::Crash(diag.clone())),
            (_, Err(stop @ Stop::Crash(_))) => Err(stop),
            _ if !self.is_cleaning && self.token.is_cancelled() => Err(Stop::Cancel),
            (Some(Outcome::Failed(error, place)), _) => Err(Stop::Leave(error.unpack(), *place)),
            (_, result) => result,
        }
    }
}

/// A kind of step on its way to a worker.
enum Work<'a> {
    One,
    Many,
    Keep,
    Do,
    Fold(Parcel<'a>),
    With(Parcel<'a>),
    Batch(usize),
}
