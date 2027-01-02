//! Makes the code of one function: its frame, its variables, and the ways out of it.
//!
//! A value of a type that is not known to be `Int`, `Bool` or `Float` lies in the frame, which is a row of places for
//! values. They are used like a stack: what a part of the code needs for itself is above `depth`, and is gone when that
//! part ends. Every place always holds something, and `Void` if nothing else. So code that has to stop can empty all places
//! above a height, whatever they hold.

use super::*;
use crate::run::{HELPERS_AT, Helper, LIMIT_AT, STOPS_AT, pack_span};
use crate::types::SIZED;
use crate::value::{BOOL_AT, HELD_AT, SIZED_AT, tag};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block as Label, ExtFuncData, FuncRef, Function as Code, InstBuilder, MemFlagsData, SigRef, Signature, StackSlot, StackSlotData, StackSlotKind, UserExternalName, UserFuncName, Value as Ssa, types};
use cranelift_frontend::{FunctionBuilder, Variable};
use std::collections::HashSet;

/// How much room a value takes.
const SIZE: i32 = size_of::<crate::value::Value>() as i32;

/// Where a value is: at this distance from an address, or from the start of the frame.
#[derive(Clone, Copy)]
pub(super) struct Spot {
    base: Option<Ssa>,
    at: i32,
}

impl Spot {
    pub fn nth(self, i: usize) -> Spot {
        Spot { at: self.at + i as i32 * SIZE, ..self }
    }
}

/// The types whose values are in registers.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Kind {
    Int,
    Bool,
    Float,
    /// By its place in `SIZED`. `UInt64` is not among them, because its numbers need not fit in an `Int`.
    Sized(u8),
}

impl Kind {
    pub fn of(ty: &Ty) -> Option<Kind> {
        match ty {
            Ty::Int => Some(Kind::Int),
            Ty::Bool => Some(Kind::Bool),
            Ty::Float => Some(Kind::Float),
            Ty::Sized(name) => SIZED.iter().position(|(n, _, high)| n == name && *high <= i64::MAX.into()).map(|i| Kind::Sized(i as u8)),
            _ => None,
        }
    }
    pub fn register(self) -> types::Type {
        match self {
            Kind::Int | Kind::Sized(_) => types::I64,
            Kind::Bool => types::I8,
            Kind::Float => types::F64,
        }
    }
}

/// What an expression gives.
#[derive(Clone, Copy)]
pub(super) enum Op {
    /// Nothing, or code that never gets here.
    Void,
    In(Kind, Ssa),
    /// It is where the caller wanted it.
    There,
}

/// An `Op` in a variable of the code generator.
pub(super) enum Kept {
    Void,
    In(Kind, Variable),
    There,
}

/// A variable.
#[derive(Clone)]
pub(super) struct Local<'a> {
    pub name: &'a str,
    pub storage: Storage,
    pub is_scope: bool,
    /// From `for var` in a view, where the runtime knows what it stands for.
    pub is_bound: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Storage {
    Register(Variable, Kind),
    /// `true` if that holds a `Cell` with the value.
    Spot(Spot, bool),
}

/// Ways to go on. The numbers are what a `Finally` passes on, and what the runtime gets to know.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Exit {
    Stop = 1,
    Return = 2,
    Break = 3,
    Continue = 4,
    /// The function calls itself as its last step, with arguments that are in place.
    Again = 5,
}

/// Something around the code that matters when it leaves.
pub(super) enum Region {
    /// `try` or `catch`.
    Catch(Label),
    /// Something has to run, whatever the way out.
    Finally { entry: Label, code: Variable, used: Vec<Exit> },
    /// Places from `depth` on are its own.
    Loop { on_break: Label, on_continue: Label, depth: usize },
}

pub(super) struct Gen<'g, 'u, 'a> {
    pub b: FunctionBuilder<'g>,
    pub unit: &'u mut Unit<'a>,
    pub machine: Ssa,
    args: Ssa,
    /// The address of `self`, and its type.
    pub this: Option<(Spot, Option<Ty>)>,
    pub call_span: Ssa,
    pub result: Spot,
    helpers: Ssa,
    /// The number types of type parameters.
    pub kinds: Variable,
    frame: StackSlot,
    pub depth: usize,
    /// How high it has been.
    pub high: usize,
    /// For each place below `depth`: whether it can hold something that has to be dropped.
    full: Vec<bool>,
    pub locals: Vec<Local<'a>>,
    pub regions: Vec<Region>,
    /// Where `?.` goes on if there is no value.
    pub stops: Vec<(Label, usize)>,
    /// Names that closures share with this code, and that change.
    shared: HashSet<&'a str>,
    pub function: Option<usize>,
    again: Option<Label>,
    done: Label,
    stopped: Label,
    signatures: HashMap<usize, SigRef>,
    entry_signature: SigRef,
    callees: HashMap<CodeId, FuncRef>,
}

pub(super) fn compile<'a>(unit: &mut Unit<'a>, job: Job<'a>, context: &mut FunctionBuilderContext) -> Code {
    let call_conv = unit.isa.default_call_conv();
    let mut signature = Signature::new(call_conv);
    signature.params.extend([AbiParam::new(types::I64); 6]);
    signature.returns.push(AbiParam::new(types::I64));
    let mut code = Code::with_name_signature(UserFuncName::user(0, job.code), signature.clone());
    let mut b = FunctionBuilder::new(&mut code, context);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let &[machine, args, this, kinds, call_span, result] = b.block_params(entry) else { unreachable!("it has six parameters") };
    let kinds_variable = b.declare_var(types::I64);
    b.def_var(kinds_variable, kinds);
    let helpers = b.ins().load(types::I64, MemFlagsData::trusted(), machine, HELPERS_AT);
    let frame = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 0, 4));
    let (done, stopped) = (b.create_block(), b.create_block());
    let entry_signature = b.import_signature(signature);
    let held = job.held.len();
    let this = match &job.this {
        Some(ty) if !job.is_closure => Some((Spot { base: Some(this), at: 0 }, Some(ty.clone()))),
        ty => job.holds_this.then(|| (Spot { base: Some(this), at: 0 }.nth(held), ty.clone())),
    };
    let own = b.block_params(entry)[2];
    let mut gen_ = Gen {
        b,
        unit,
        machine,
        args,
        this,
        call_span,
        result: Spot { base: Some(result), at: 0 },
        helpers,
        kinds: kinds_variable,
        frame,
        depth: 0,
        high: 0,
        full: Vec::new(),
        locals: Vec::new(),
        regions: Vec::new(),
        stops: Vec::new(),
        shared: scan::shared(&job.source),
        function: job.function,
        again: None,
        done,
        stopped,
        signatures: HashMap::new(),
        entry_signature,
        callees: HashMap::new(),
    };
    gen_.whole(job, own);
    gen_.b.seal_all_blocks();
    let config = gen_.unit.isa.frontend_config();
    gen_.b.finalize(config);
    code
}

impl<'a> Gen<'_, '_, 'a> {
    fn whole(&mut self, job: Job<'a>, held: Ssa) {
        // How many places the frame needs is known only at the end, so they are emptied in a block that is filled then.
        let (empty, start) = (self.b.create_block(), self.b.create_block());
        self.check_limits();
        self.b.ins().jump(empty, &[]);
        self.b.switch_to_block(start);

        for (i, held_one) in job.held.iter().enumerate() {
            let spot = Spot { base: Some(held), at: 0 }.nth(i);
            self.locals.push(Local { name: held_one.name, storage: Storage::Spot(spot, held_one.is_cell), is_scope: held_one.is_scope, is_bound: false });
        }
        let params: Vec<Option<Kind>> = job.params.iter().map(|(name, ty)| ty.as_ref().and_then(Kind::of).filter(|_| !self.shared.contains(name))).collect();
        for (i, ((name, ty), kind)) in job.params.iter().zip(&params).enumerate() {
            let spot = self.arg(i);
            let storage = match kind {
                Some(kind) => {
                    let variable = self.b.declare_var(kind.register());
                    let value = self.unbox(spot, *kind, None);
                    self.b.def_var(variable, value);
                    Storage::Register(variable, *kind)
                }
                None => Storage::Spot(spot, self.share(name, spot)),
            };
            self.locals.push(Local { name, storage, is_scope: *ty == Some(Ty::Scope), is_bound: false });
        }
        if let Some(id) = job.function
            && self.calls_itself(id)
        {
            let again = self.b.create_block();
            self.again = Some(again);
            self.b.ins().jump(again, &[]);
            self.b.switch_to_block(again);
            self.go_on();
        }

        match &job.source {
            Source_::Expr(value) => {
                let op = self.eval(value, self.result);
                self.store(op, self.result);
            }
            Source_::Block(block) => self.discard_stmts(block.stmts.iter().collect()),
            Source_::Stmts(all) => self.discard_stmts(all.clone()),
            Source_::View(block) => self.view_block(block),
        }
        self.b.ins().jump(self.done, &[]);

        self.b.switch_to_block(self.done);
        self.drop_params(&params, job.borrows);
        let zero = self.int(0);
        self.b.ins().return_(&[zero]);

        self.b.switch_to_block(self.stopped);
        self.empty(0, self.high);
        if job.is_body {
            self.help(Helper::end_body, &[]);
        }
        self.drop_params(&params, job.borrows);
        let one = self.int(1);
        self.b.ins().return_(&[one]);

        self.b.switch_to_block(empty);
        for i in 0..self.high {
            self.set_tag(self.place(i), tag::VOID);
        }
        self.b.ins().jump(start, &[]);
        self.b.func.sized_stack_slots[self.frame].size = (self.high.max(1) as i32 * SIZE) as u32;
    }

    fn drop_params(&mut self, params: &[Option<Kind>], borrows: bool) {
        for (i, _) in params.iter().enumerate().filter(|(_, kind)| kind.is_none() && !borrows) {
            self.drop_at(self.arg(i));
        }
    }

    fn calls_itself(&self, id: usize) -> bool {
        // The finder looks at every function, so this only saves a block.
        let info = &self.unit.program.functions[id];
        info.decl.memo.is_none() && info.action.is_none()
    }

    /// Stops if the stack is used up or the task was cancelled.
    fn check_limits(&mut self) {
        let here = self.b.ins().get_stack_pointer(types::I64);
        let limit = self.b.ins().load(types::I64, MemFlagsData::trusted(), self.machine, LIMIT_AT);
        let is_low = self.b.ins().icmp(IntCC::UnsignedLessThan, here, limit);
        let stops = self.stop_count();
        let is_low = self.b.ins().uextend(types::I64, is_low);
        let asks = self.b.ins().bor(is_low, stops);
        let (slow, fast) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        self.b.ins().brif(asks, slow, &[], fast, &[]);
        self.b.switch_to_block(slow);
        let result = self.help(Helper::halt, &[self.call_span]);
        // Nothing is in the frame yet, which is not even emptied. Only the arguments are there, and the caller has them.
        let refused = self.b.create_block();
        self.b.ins().brif(result, refused, &[], fast, &[]);
        self.b.switch_to_block(refused);
        self.b.ins().return_(&[result]);
        self.b.switch_to_block(fast);
    }

    fn stop_count(&mut self) -> Ssa {
        let stops = self.b.ins().load(types::I64, MemFlagsData::trusted(), self.machine, STOPS_AT);
        self.b.ins().load(types::I64, MemFlagsData::new(), stops, 0)
    }

    /// In every step of a loop: stops if the task was cancelled.
    pub fn go_on(&mut self) {
        let stops = self.stop_count();
        let (slow, fast) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        self.b.ins().brif(stops, slow, &[], fast, &[]);
        self.b.switch_to_block(slow);
        self.attempt(Helper::go_on, &[]);
        self.b.ins().jump(fast, &[]);
        self.b.switch_to_block(fast);
    }

    // ------------------------------------------------------------ Calls

    pub fn int(&mut self, n: i64) -> Ssa {
        self.b.ins().iconst(types::I64, n)
    }
    pub fn num(&mut self, n: usize) -> Ssa {
        self.int(n as i64)
    }
    pub fn span(&mut self, span: Span) -> Ssa {
        self.int(pack_span(span) as i64)
    }
    pub fn name(&mut self, name: &str) -> Ssa {
        let place = self.unit.name(name);
        self.num(place)
    }

    /// Calls a function of the runtime.
    pub fn help(&mut self, helper: Helper, args: &[Ssa]) -> Ssa {
        let call_conv = self.unit.isa.default_call_conv();
        let signature = match self.signatures.get(&args.len()) {
            Some(known) => *known,
            None => {
                let mut signature = Signature::new(call_conv);
                signature.params.extend(args.iter().map(|_| AbiParam::new(types::I64)).chain([AbiParam::new(types::I64)]));
                signature.returns.push(AbiParam::new(types::I64));
                let new = self.b.import_signature(signature);
                self.signatures.insert(args.len(), new);
                new
            }
        };
        let address = self.b.ins().load(types::I64, MemFlagsData::trusted().with_readonly(true), self.helpers, helper as i32 * 8);
        let args: Vec<Ssa> = std::iter::once(self.machine).chain(args.iter().copied()).collect();
        let call = self.b.ins().call_indirect(signature, address, &args);
        self.b.inst_results(call)[0]
    }

    /// Calls one that can stop early.
    pub fn attempt(&mut self, helper: Helper, args: &[Ssa]) {
        let stopped = self.help(helper, args);
        self.stop_if(stopped);
    }

    /// Goes to whatever deals with that if this is not 0.
    pub fn stop_if(&mut self, stopped: Ssa) {
        let target = self.route(Exit::Stop);
        let next = self.b.create_block();
        self.b.ins().brif(stopped, target, &[], next, &[]);
        self.b.switch_to_block(next);
    }

    /// Runs another piece of code.
    pub fn enter(&mut self, code: CodeId, args: Ssa, this: Ssa, kinds: Ssa, span: Ssa, to: Spot) {
        let callee = match self.callees.get(&code) {
            Some(known) => *known,
            None => {
                let name = self.b.func.declare_imported_user_function(UserExternalName::new(0, code));
                let new = self.b.import_function(ExtFuncData { name: ExternalName::user(name), signature: self.entry_signature, colocated: true, patchable: false });
                self.callees.insert(code, new);
                new
            }
        };
        let to = self.address(to);
        let call = self.b.ins().call(callee, &[self.machine, args, this, kinds, span, to]);
        let stopped = self.b.inst_results(call)[0];
        self.stop_if(stopped);
    }

    // ------------------------------------------------------------ Ways out

    /// Where to go for this. Nothing may come between this and the jump, unless it leaves the variables of the code alone.
    pub fn route(&mut self, exit: Exit) -> Label {
        for region in self.regions.iter_mut().rev() {
            match region {
                Region::Catch(handler) if exit == Exit::Stop => return *handler,
                Region::Loop { on_break, .. } if exit == Exit::Break => return *on_break,
                Region::Loop { on_continue, .. } if exit == Exit::Continue => return *on_continue,
                Region::Finally { entry, code, used } => {
                    if !used.contains(&exit) {
                        used.push(exit);
                    }
                    let (entry, code) = (*entry, *code);
                    let number = self.b.ins().iconst(types::I64, exit as i64);
                    self.b.def_var(code, number);
                    return entry;
                }
                _ => {}
            }
        }
        match exit {
            Exit::Stop => self.stopped,
            Exit::Again => self.again.expect("only functions call themselves"),
            _ => self.done,
        }
    }

    /// Leaves. Code after it is never reached.
    pub fn exit(&mut self, exit: Exit) {
        // The places that the code leaves behind are emptied here, unless a `Finally` comes first, which does that.
        let target = self.regions.iter().rev().find_map(|region| match region {
            Region::Finally { .. } => Some(None),
            Region::Loop { depth, .. } if matches!(exit, Exit::Break | Exit::Continue) => Some(Some(*depth)),
            _ => None,
        });
        if exit != Exit::Stop && let Some(depth) = target.unwrap_or(Some(0)) {
            self.drop_live(depth);
        }
        let target = self.route(exit);
        self.b.ins().jump(target, &[]);
        let next = self.b.create_block();
        self.b.switch_to_block(next);
    }

    /// Runs `body`, and then `after` whatever happens. `after` gets how it ended, and gives how to go on. The result says
    /// what `body` gave, if it came to its end.
    pub fn finally(&mut self, body: impl FnOnce(&mut Self) -> Op, after: impl FnOnce(&mut Self, Ssa) -> Ssa) -> Op {
        let (entry, code) = (self.b.create_block(), self.b.declare_var(types::I64));
        self.regions.push(Region::Finally { entry, code, used: vec![Exit::Stop] });
        let (depth, outer_high) = (self.depth, std::mem::replace(&mut self.high, self.depth));
        let op = body(self);
        let held = self.hold(op);
        let zero = self.int(0);
        self.b.def_var(code, zero);
        self.b.ins().jump(entry, &[]);
        let Some(Region::Finally { used, .. }) = self.regions.pop() else { unreachable!("it was pushed above") };
        self.b.switch_to_block(entry);
        let how = self.b.use_var(code);
        if self.high > depth {
            let (left, next) = (self.b.create_block(), self.b.create_block());
            self.b.ins().brif(how, left, &[], next, &[]);
            self.b.switch_to_block(left);
            self.empty(depth, self.high);
            self.b.ins().jump(next, &[]);
            self.b.switch_to_block(next);
        }
        self.high = self.high.max(outer_high);
        let how = after(self, how);
        for exit in used {
            let is_it = self.b.ins().icmp_imm_u(IntCC::Equal, how, exit as i64);
            let (leaves, next) = (self.b.create_block(), self.b.create_block());
            self.b.ins().brif(is_it, leaves, &[], next, &[]);
            self.b.switch_to_block(leaves);
            self.exit(exit);
            self.b.switch_to_block(next);
        }
        self.held(held)
    }

    /// Runs `body`. If something in it stops, `handler` runs in its place, after everything that it left is gone.
    pub fn catch(&mut self, body: impl FnOnce(&mut Self) -> Op, handler: impl FnOnce(&mut Self)) -> Op {
        let (caught, next) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(caught);
        self.regions.push(Region::Catch(caught));
        let (depth, outer_high) = (self.depth, std::mem::replace(&mut self.high, self.depth));
        let op = body(self);
        self.regions.pop();
        let held = self.hold(op);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(caught);
        self.empty(depth, self.high);
        self.high = self.high.max(outer_high);
        handler(self);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        self.held(held)
    }

    /// Keeps a result for when several ways have come together.
    pub fn hold(&mut self, op: Op) -> Kept {
        match op {
            Op::Void => Kept::Void,
            Op::There => Kept::There,
            Op::In(kind, value) => {
                let variable = self.b.declare_var(kind.register());
                self.b.def_var(variable, value);
                Kept::In(kind, variable)
            }
        }
    }
    pub fn held(&mut self, kept: Kept) -> Op {
        match kept {
            Kept::Void => Op::Void,
            Kept::There => Op::There,
            Kept::In(kind, variable) => Op::In(kind, self.b.use_var(variable)),
        }
    }

    // ------------------------------------------------------------ The frame

    pub fn place(&self, i: usize) -> Spot {
        Spot { base: None, at: 0 }.nth(i)
    }
    fn arg(&self, i: usize) -> Spot {
        Spot { base: Some(self.args), at: 0 }.nth(i)
    }
    pub fn spot_at(&self, base: Ssa) -> Spot {
        Spot { base: Some(base), at: 0 }
    }
    pub fn arg_spot(&self, i: usize) -> Spot {
        self.arg(i)
    }

    pub fn address(&mut self, spot: Spot) -> Ssa {
        match spot.base {
            None => self.b.ins().stack_addr(types::I64, self.frame, spot.at),
            Some(base) if spot.at == 0 => base,
            Some(base) => self.b.ins().iadd_imm_s(base, i64::from(spot.at)),
        }
    }
    /// 0 stands for nothing.
    pub fn address_or_none(&mut self, spot: Option<Spot>) -> Ssa {
        if let Some(spot) = spot { self.address(spot) } else { self.int(0) }
    }
    pub fn load(&mut self, ty: types::Type, spot: Spot, at: i32) -> Ssa {
        match spot.base {
            None => self.b.ins().stack_load(types::I64, ty, self.frame, spot.at + at),
            Some(base) => self.b.ins().load(ty, MemFlagsData::trusted(), base, spot.at + at),
        }
    }
    fn save(&mut self, value: Ssa, spot: Spot, at: i32) {
        match spot.base {
            None => self.b.ins().stack_store(types::I64, value, self.frame, spot.at + at),
            Some(base) => self.b.ins().store(MemFlagsData::trusted(), value, base, spot.at + at),
        };
    }
    pub fn tag(&mut self, spot: Spot) -> Ssa {
        self.load(types::I8, spot, 0)
    }
    pub fn has_tag(&mut self, spot: Spot, tag: u8) -> Ssa {
        let found = self.tag(spot);
        self.b.ins().icmp_imm_u(IntCC::Equal, found, i64::from(tag))
    }
    /// Makes it a value without anything inside. What was there must be gone.
    pub fn set_tag(&mut self, spot: Spot, tag: u8) {
        let tag = self.b.ins().iconst(types::I8, i64::from(tag));
        self.save(tag, spot, 0);
    }

    /// A new place on top, which holds nothing yet.
    pub fn push(&mut self) -> usize {
        self.full.push(false);
        self.depth += 1;
        self.high = self.high.max(self.depth);
        self.depth - 1
    }
    /// Notes whether a place can hold something that has to be dropped.
    pub fn mark(&mut self, place: usize, full: bool) {
        self.full[place] = full;
    }
    /// Drops all places from this one on.
    pub fn release(&mut self, from: usize) {
        self.drop_live(from);
        self.full.truncate(from);
        self.depth = from;
    }
    /// The same, but the code after it still has them. This is for a way out.
    pub fn drop_live(&mut self, from: usize) {
        for i in (from..self.depth).rev() {
            if self.full[i] {
                self.drop_at(self.place(i));
            }
        }
    }
    /// Forgets places without dropping what they hold, because that is done.
    pub fn forget(&mut self, from: usize) {
        self.full.truncate(from);
        self.depth = from;
    }
    /// Drops a value, and leaves `Void` unless it was one without anything inside.
    pub fn drop_at(&mut self, spot: Spot) {
        let tag = self.tag(spot);
        let owns = self.b.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, tag, i64::from(tag::POINTER));
        let (slow, next) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(owns, slow, &[], next, &[]);
        self.b.switch_to_block(slow);
        let (at, one) = (self.address(spot), self.int(1));
        self.help(Helper::drop_values, &[at, one]);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
    }
    /// Empties places that may hold anything.
    pub fn empty(&mut self, from: usize, to: usize) {
        if to > from {
            let (at, count) = (self.address(self.place(from)), self.num(to - from));
            self.help(Helper::drop_values, &[at, count]);
        }
    }

    /// Moves a value. What was at `to` must be gone.
    pub fn shift(&mut self, from: Spot, to: Spot) {
        for at in (0..SIZE).step_by(16) {
            let part = self.load(types::I8X16, from, at);
            self.save(part, to, at);
        }
        self.set_tag(from, tag::VOID);
    }

    /// Copies a value to where nothing is.
    pub fn copy(&mut self, from: Spot, to: Spot) {
        let tag = self.tag(from);
        let owns = self.b.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, tag, i64::from(tag::POINTER));
        let (slow, fast, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.ins().brif(owns, slow, &[], fast, &[]);
        self.b.switch_to_block(slow);
        let (a, b) = (self.address(from), self.address(to));
        self.help(Helper::copy, &[a, b]);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(fast);
        for at in (0..SIZE).step_by(16) {
            let part = self.load(types::I8X16, from, at);
            self.save(part, to, at);
        }
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
    }

    /// Writes a result to where the caller wanted it. What was there must be gone.
    pub fn store(&mut self, op: Op, to: Spot) {
        match op {
            Op::There => {}
            Op::Void => self.set_tag(to, tag::VOID),
            Op::In(Kind::Sized(i), value) => {
                let args = [self.int(i.into()), value, self.address(to)];
                self.help(Helper::sized, &args);
            }
            Op::In(kind, value) => {
                let (tag, at) = match kind {
                    Kind::Int => (tag::INT, HELD_AT),
                    Kind::Bool => (tag::BOOL, BOOL_AT),
                    Kind::Float => (tag::FLOAT, HELD_AT),
                    Kind::Sized(_) => unreachable!("done above"),
                };
                self.set_tag(to, tag);
                self.save(value, to, at);
            }
        }
    }

    /// Takes a value of this kind out of memory. It is checked, because everything else relies on it.
    pub fn unbox(&mut self, from: Spot, kind: Kind, span: Option<Span>) -> Ssa {
        let (wanted, at) = match kind {
            Kind::Int => (tag::INT, HELD_AT),
            Kind::Bool => (tag::BOOL, BOOL_AT),
            Kind::Float => (tag::FLOAT, HELD_AT),
            // The lower half of it, which holds all of these numbers.
            Kind::Sized(_) => (tag::SIZED, SIZED_AT),
        };
        let found = self.tag(from);
        let is_other = self.b.ins().icmp_imm_u(IntCC::NotEqual, found, i64::from(wanted));
        let (other, next) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(other);
        self.b.ins().brif(is_other, other, &[], next, &[]);
        self.b.switch_to_block(other);
        let span = span.map_or(self.call_span, |span| self.span(span));
        let stopped = self.help(Helper::surprise, &[span]);
        self.stop_if(stopped);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        self.load(kind.register(), from, at)
    }

    // ------------------------------------------------------------ Variables

    pub fn local(&self, name: &str) -> Option<&Local<'a>> {
        self.locals.iter().rev().find(|l| l.name == name)
    }

    /// Puts a value in a `Cell` if closures share the variable and it changes. Returns whether it did.
    pub fn share(&mut self, name: &str, spot: Spot) -> bool {
        let is_shared = self.shared.contains(name);
        if is_shared {
            let at = self.address(spot);
            self.help(Helper::cell, &[at]);
        }
        is_shared
    }

    /// Gives a name to what an expression gave, which is in the topmost place unless it is in a register.
    pub fn declare(&mut self, name: &'a str, op: Op, place: usize) {
        let storage = match op {
            Op::In(kind, value) if !self.shared.contains(name) => {
                let variable = self.b.declare_var(kind.register());
                self.b.def_var(variable, value);
                Storage::Register(variable, kind)
            }
            _ => {
                let spot = self.place(place);
                self.store(op, spot);
                let is_cell = self.share(name, spot);
                self.mark(place, is_cell || matches!(op, Op::There));
                Storage::Spot(spot, is_cell)
            }
        };
        self.locals.push(Local { name, storage, is_scope: false, is_bound: false });
    }

    /// Reads a variable. `kind` is its type here, if that is one for registers.
    pub fn read_local(&mut self, storage: Storage, kind: Option<Kind>, to: Spot, span: Span) -> Op {
        match storage {
            Storage::Register(variable, kind) => Op::In(kind, self.b.use_var(variable)),
            Storage::Spot(spot, false) => match kind {
                Some(kind) => Op::In(kind, self.unbox(spot, kind, Some(span))),
                None => {
                    self.copy(spot, to);
                    Op::There
                }
            },
            Storage::Spot(spot, true) => {
                let (from, to) = (self.address(spot), self.address(to));
                self.help(Helper::cell_get, &[from, to]);
                Op::There
            }
        }
    }
}

/// Finds the variables that need a place of their own, because closures or widgets share them.
pub(super) mod scan {
    use super::*;

    #[derive(Default)]
    struct Scan<'a> {
        /// Names in closures.
        captured: HashSet<&'a str>,
        assigned: HashSet<&'a str>,
        /// Names that widgets change.
        bound: HashSet<&'a str>,
        /// How many closures there are around this.
        inside: usize,
    }

    /// The names that closures use and that get new values, somewhere in this code. Another variable with the same name can
    /// make this too careful, but never wrong.
    pub fn shared<'a>(source: &Source_<'a>) -> HashSet<&'a str> {
        let mut scan = Scan::default();
        match source {
            Source_::Expr(value) => scan.expr(value),
            Source_::Block(block) | Source_::View(block) => scan.block(block),
            Source_::Stmts(all) => all.iter().for_each(|s| scan.stmt(s)),
        }
        scan.captured.intersection(&scan.assigned).chain(&scan.bound).copied().collect()
    }

    /// The names that get new values in a closure. The checker notes only those that are read.
    pub fn assigned(body: &Body) -> Vec<&str> {
        let mut scan = Scan::default();
        scan.body(body);
        let mut all: Vec<&str> = scan.assigned.into_iter().collect();
        // Always in the same order, so that the same program gives the same code.
        all.sort();
        all
    }

    /// The variable that an assignment to this changes.
    fn root(place: &Expr) -> Option<&str> {
        match &place.kind {
            ExprKind::Name(name) => Some(name),
            ExprKind::Member { object, .. } | ExprKind::Index { object, .. } => root(object),
            _ => None,
        }
    }

    impl<'a> Scan<'a> {
        fn block(&mut self, block: &'a Block) {
            block.stmts.iter().for_each(|s| self.stmt(s));
        }
        fn body(&mut self, body: &'a Body) {
            match body {
                Body::Block(block) => self.block(block),
                Body::Expr(value) => self.expr(value),
            }
        }
        fn args(&mut self, args: &'a [Arg]) {
            for arg in args {
                if arg.label.as_ref().is_some_and(|l| l.text == "bind") {
                    self.bound.extend(root(&arg.value));
                }
                self.expr(&arg.value);
            }
        }
        fn pattern(&mut self, pattern: &'a Pattern) {
            match &pattern.kind {
                PatternKind::Any | PatternKind::Name(_) | PatternKind::Typed { .. } => {}
                PatternKind::Literal(value) => self.expr(value),
                PatternKind::Range { start, end, .. } => [start, end].into_iter().for_each(|e| self.expr(e)),
                PatternKind::Variant { fields, .. } | PatternKind::Tuple(fields) | PatternKind::Data { fields, .. } => fields.iter().for_each(|p| self.pattern(p)),
                PatternKind::List { before, after, .. } => before.iter().chain(after).for_each(|p| self.pattern(p)),
            }
        }
        fn stmt(&mut self, stmt: &'a Stmt) {
            match &stmt.kind {
                StmtKind::Declare { value, .. } => value.iter().for_each(|v| self.expr(v)),
                StmtKind::Use { value, close, .. } => {
                    self.expr(value);
                    self.body(close);
                }
                StmtKind::Assign { place, value, .. } => {
                    self.assigned.extend(root(place));
                    self.expr(place);
                    self.expr(value);
                }
                StmtKind::For { variable, pattern, items, body } => {
                    if *variable {
                        self.assigned.extend(root(items));
                    }
                    self.pattern(pattern);
                    self.expr(items);
                    self.block(body);
                }
                StmtKind::ParallelFor { items, at_once, work } => {
                    self.expr(items);
                    at_once.iter().for_each(|e| self.expr(e));
                    self.expr(work);
                }
                StmtKind::While { condition, body, .. } => {
                    self.expr(condition);
                    self.block(body);
                }
                StmtKind::Scope { body, .. } => self.block(body),
                StmtKind::Defer(body) => self.body(body),
                StmtKind::Assert { value, .. } | StmtKind::Expr(value) => self.expr(value),
                StmtKind::Widget { widget, children } => {
                    self.expr(widget);
                    self.block(children);
                }
            }
        }
        fn expr(&mut self, expr: &'a Expr) {
            match &expr.kind {
                ExprKind::Name(name) => {
                    if self.inside > 0 {
                        self.captured.insert(name);
                    }
                }
                ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Char(_) | ExprKind::Bool(_) | ExprKind::None | ExprKind::SelfValue | ExprKind::Variant(_) | ExprKind::Break | ExprKind::Continue => {}
                ExprKind::Str(parts) => parts.iter().for_each(|p| if let StrPart::Expr(e) = p { self.expr(e) }),
                ExprKind::List(items) | ExprKind::Tuple(items) | ExprKind::Parallel(items) => items.iter().for_each(|e| self.expr(e)),
                ExprKind::Map(entries) => entries.iter().flat_map(|(k, v)| [k, v]).for_each(|e| self.expr(e)),
                ExprKind::Member { object, .. } => self.expr(object),
                ExprKind::Index { object, index } => [object, index].into_iter().for_each(|e| self.expr(e)),
                ExprKind::Call { function, args, .. } => {
                    self.expr(function);
                    self.args(args);
                }
                ExprKind::With { object, fields } => {
                    self.expr(object);
                    fields.iter().for_each(|(_, e)| self.expr(e));
                }
                ExprKind::Range { start, end, .. } => [start, end].into_iter().flatten().for_each(|e| self.expr(e)),
                ExprKind::Unary { value, .. } | ExprKind::Try(value) | ExprKind::Fail(value) => self.expr(value),
                ExprKind::Binary { left, right, .. } => [left, right].into_iter().for_each(|e| self.expr(e)),
                ExprKind::Fallback { value, fallback } | ExprKind::Catch { value, fallback } => [value, fallback].into_iter().for_each(|e| self.expr(e)),
                ExprKind::CatchBlock { value, body, .. } => {
                    self.expr(value);
                    self.block(body);
                }
                ExprKind::Closure { body, .. } => {
                    self.inside += 1;
                    self.body(body);
                    self.inside -= 1;
                }
                ExprKind::If { condition, then, otherwise, .. } => {
                    self.expr(condition);
                    self.block(then);
                    otherwise.iter().for_each(|e| self.expr(e));
                }
                ExprKind::Match { value, arms } => {
                    self.expr(value);
                    for arm in arms {
                        self.pattern(&arm.pattern);
                        arm.guard.iter().for_each(|e| self.expr(e));
                        self.expr(&arm.body);
                    }
                }
                ExprKind::Block(block) | ExprKind::Unsafe(block) => self.block(block),
                ExprKind::Return(value) => value.iter().for_each(|e| self.expr(e)),
            }
        }
    }
}
