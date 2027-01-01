//! `Decimal` and `Date`. The runtime does the calculations, with the same code as the interpreter.

use super::*;
use crate::run::TOO_MANY_DIGITS;

/// The two halves of its digits, and how many of them are decimals. Equal numbers look the same.
pub(super) const DECIMAL: &str = "{ i64, i64, i64 }";

pub(super) fn decimal(n: Decimal) -> Val {
    let (digits, decimals) = n.parts();
    Val::new(Ty::Decimal, format!("{{ i64 {}, i64 {}, i64 {decimals} }}", digits as i64, (digits >> 64) as i64))
}

impl<'a> Writer<'a> {
    /// Calls a function of the runtime that says whether its exact result fits.
    pub(super) fn decimal_call(&mut self, name: &str, numbers: &[&Val], whole: &[&str], span: Span) -> Made {
        let mut list = Vec::new();
        for n in numbers {
            list.push(format!("ptr {}", self.spill(n, span)?));
        }
        list.extend(whole.iter().map(|n| format!("i64 {n}")));
        let ty = if name == "to_text" { Ty::Str } else { Ty::Decimal };
        let written = self.known(&ty, span)?;
        let out = self.place(&written);
        let fits = self.value(format!("call zeroext i1 @invar_decimal_{name}({}, ptr {out})", list.join(", ")));
        let wrong = self.value(format!("xor i1 {fits}, true"));
        self.crash_if(&wrong, span, TOO_MANY_DIGITS);
        Ok(Val::new(ty, self.value(format!("load {written}, ptr {out}"))))
    }

    /// A whole number as a `Decimal`.
    fn widen(&mut self, n: &Val, span: Span) -> Made {
        if n.ty == Ty::Decimal {
            return Ok(n.clone());
        }
        let wide = match self.known(&n.ty, span)?.as_str() {
            "i64" => n.code.clone(),
            narrow => self.value(format!("{} {narrow} {} to i64", if is_signed(&n.ty) { "sext" } else { "zext" }, n.code)),
        };
        let high = if is_signed(&n.ty) { self.value(format!("ashr i64 {wide}, 63")) } else { "0".into() };
        let code = self.value(format!("insertvalue {DECIMAL} zeroinitializer, i64 {wide}, 0"));
        Ok(Val::new(Ty::Decimal, self.value(format!("insertvalue {DECIMAL} {code}, i64 {high}, 1"))))
    }

    pub(super) fn decimal_arithmetic(&mut self, op: BinaryOp, a: &Val, b: &Val, span: Span) -> Made {
        let (a, b) = (self.widen(a, span)?, self.widen(b, span)?);
        let name = match op {
            BinaryOp::Add => "add",
            BinaryOp::Sub => "subtract",
            BinaryOp::Mul => "multiply",
            _ => return refuse(span, "this calculation"),
        };
        self.decimal_call(name, &[&a, &b], &[], span)
    }

    /// `Date(2027, 1, 15)`
    pub(super) fn make_date(&mut self, args: &'a [Arg], span: Span) -> Made {
        let slots = ["year", "month", "day"].map(|name| Slot { name, ty: Some(Ty::Int), default: None });
        let Some(parts) = self.args(args, &slots, None, span)? else { return Ok(Val::never()) };
        let out = self.place("i64");
        let [year, month, day] = [0, 1, 2].map(|i| parts[i].code.as_str());
        let fits = self.value(format!("call zeroext i1 @invar_make_date(i64 {year}, i64 {month}, i64 {day}, ptr {out})"));
        let wrong = self.value(format!("xor i1 {fits}, true"));
        self.crash_with_three(&wrong, span, "there is no date \u{1}-\u{2}-\u{3}", [year, month, day]);
        Ok(Val::new(Ty::Date, self.value(format!("load i64, ptr {out}"))))
    }

    /// A function or property of a `Decimal` or `Date`, or `to_decimal`.
    pub(super) fn number_call(&mut self, value: &Val, name: &str, args: &[Val], span: Span) -> Made {
        let part = |w: &mut Self, i: usize| Val::new(Ty::Int, w.value(format!("call i64 @invar_date_part(i64 {}, i32 {i})", value.code)));
        Ok(match name {
            "to_decimal" => self.widen(value, span)?,
            "round" | "to_text" => {
                let count = args[0].code.clone();
                self.check_decimals(&count, span);
                self.decimal_call(name, &[value], &[&count], span)?
            }
            "percent" => self.decimal_call(name, &[value], &[&args[0].code], span)?,
            "divide" => {
                let none = self.equal(&args[0], &decimal(Decimal::default()), span)?;
                self.crash_if(&none, span, "this divides by zero");
                let count = args[1].code.clone();
                self.check_decimals(&count, span);
                self.decimal_call(name, &[value, &args[0]], &[&count], span)?
            }
            "year" => part(self, 0),
            "month" => part(self, 1),
            "day" => part(self, 2),
            "days_until" => Val::new(Ty::Int, self.value(format!("sub i64 {}, {}", args[0].code, value.code))),
            "plus_days" => {
                let out = self.place("i64");
                let fits = self.value(format!("call zeroext i1 @invar_plus_days(i64 {}, i64 {}, ptr {out})", value.code, args[0].code));
                let wrong = self.value(format!("xor i1 {fits}, true"));
                self.crash_if(&wrong, span, "this date is outside the years 1 to 9999");
                Val::new(Ty::Date, self.value(format!("load i64, ptr {out}")))
            }
            _ => return refuse(span, &format!("`{name}`")),
        })
    }

    fn check_decimals(&mut self, count: &str, span: Span) {
        let most = Decimal::MAX_DECIMALS;
        let wrong = self.value(format!("icmp ugt i64 {count}, {most}"));
        self.crash_with(&wrong, span, &format!("a `Decimal` has 0 to {most} decimals, not \u{1}"), count, "0");
    }
}
