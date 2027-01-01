//! Waiting, repeating and time limits.

use super::turns::Wait;
use super::*;
use crate::tasks::{Filter, Halt, Parcel, ReceiverEnd};
use std::time::{Duration, Instant};

/// The moment after this much time, or a far one if there is none.
fn after(micros: i64) -> Instant {
    let now = Instant::now();
    now.checked_add(Duration::from_micros(micros.max(0) as u64)).unwrap_or_else(|| now + Duration::from_secs(86_400 * 365 * 30))
}

impl<'a> Machine<'a, '_> {
    /// Lets others run until then.
    fn wait_until(&mut self, until: Instant, span: Span) -> Eval<'a, ()> {
        let waited = self.wait(Wait::Tasks, |m| {
            m.turns.look_again_at(until);
            (Instant::now() >= until).then_some(())
        });
        waited.or_else(|halt| self.halted(halt, span))
    }

    pub fn wait_for(&mut self, micros: i64, span: Span) -> Eval<'a> {
        self.wait_until(after(micros), span)?;
        Ok(Value::Void)
    }

    /// `retry(work, times: 3, wait: ...)`
    pub fn retry(&mut self, work: &Value<'a>, times: i64, pause: i64, span: Span) -> Eval<'a> {
        if times < 1 {
            return crash(span, format!("`times` is at least 1, and this is {times}"));
        }
        for _ in 1..times {
            match self.call_value(work, Vec::new(), span) {
                Err(Stop::Fail(_) | Stop::Leave(..)) => self.wait_until(after(pause), span)?,
                result => return result,
            }
        }
        self.call_value(work, Vec::new(), span)
    }

    /// `every(pause, work)`, which ends only with an error or when it is cancelled.
    pub fn every(&mut self, pause: i64, work: &Value<'a>, span: Span) -> Eval<'a> {
        if pause <= 0 {
            return crash(span, "the time between two runs must be longer than 0");
        }
        loop {
            // From start to start, so that the length of the work does not add up.
            let next = after(pause);
            self.call_value(work, Vec::new(), span)?;
            self.wait_until(next, span)?;
        }
    }

    /// `within(limit, work)`
    pub fn within(&mut self, limit: i64, work: &Value<'a>, span: Span) -> Eval<'a> {
        let own = Token::until(self.token.clone(), after(limit));
        let outer = std::mem::replace(&mut self.token, own);
        let result = self.call_value(work, Vec::new(), span);
        self.token = outer;
        match result {
            // If the code around this was cancelled too, that is why.
            Err(Stop::Cancel) if !self.token.is_cancelled() => {
                self.failure("TimedOut", format!("this took longer than {}", crate::time::show_duration(limit)))
            }
            result => result,
        }
    }

    /// The next value of a receiver, or `None` if there will be no more.
    pub(super) fn next_parcel(&mut self, end: &ReceiverEnd<'a>) -> Result<Option<Parcel<'a>>, Halt> {
        let Some((source, filter)) = end.source() else { return self.wait(Wait::Tasks, |_| end.receive()) };
        match filter {
            Filter::Debounce(quiet) => {
                let Some(mut held) = self.next_parcel(source)? else { return Ok(None) };
                loop {
                    let until = after(*quiet);
                    let next = self.wait(Wait::Tasks, |m| {
                        m.turns.look_again_at(until);
                        source.receive().map(Some).or_else(|| (Instant::now() >= until).then_some(None))
                    })?;
                    match next {
                        Some(Some(newer)) => held = newer,
                        // It was quiet for long enough, or nothing more will come.
                        Some(None) | None => return Ok(Some(held)),
                    }
                }
            }
            Filter::Throttle(pause, open) => loop {
                let Some(value) = self.next_parcel(source)? else { return Ok(None) };
                let mut open = open.lock().unwrap_or_else(|e| e.into_inner());
                if open.is_none_or(|open| Instant::now() >= open) {
                    *open = Some(after(*pause));
                    return Ok(Some(value));
                }
            },
        }
    }

    pub fn filtered(&mut self, end: &Arc<ReceiverEnd<'a>>, name: &str, time: &Value<'a>, span: Span) -> Eval<'a> {
        let Value::Duration(time) = *time else { return unsupported(span, "this time") };
        if end.source().is_some() {
            return crash(span, "this receiver already leaves out values, so it cannot do that twice");
        }
        let filter = if name == "debounce" { Filter::Debounce(time) } else { Filter::Throttle(time, Default::default()) };
        Ok(Value::Receiver(Arc::new(ReceiverEnd::filtered(end.clone(), filter))))
    }
}
