//! Machine code that is ready to run.

use crate::image::{CodeId, Image};
use crate::types::Ty;
use crate::value::{Plain, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// How compiled code is called: the machine, the arguments, the value it belongs to or what it captured, the number types
/// of its type parameters, the place of the call, and where the result goes. It gives 0, or 1 if it stopped early, and
/// then `Machine::pending` says why. The code empties the places of its own parameters.
pub(crate) type Entry = unsafe extern "C" fn(*mut (), *mut Value<'static>, *const Value<'static>, u64, u64, *mut Value<'static>) -> u64;

/// What number types the type parameters around some code stand for, by the numbers of their names.
pub(crate) type KindList = Vec<(u32, &'static Ty)>;

/// A program in memory.
pub(crate) struct Loaded {
    pub image: Image,
    /// Where libraries that come with the program are.
    pub folder: PathBuf,
    /// The constants that the compiler computed. All tasks share them.
    constants: Vec<Option<Plain<'static>>>,
    memory: Option<memmap2::Mmap>,
    /// Lists of number types that calls have passed on. Code knows them by their place here, counted from 1.
    kinds: Mutex<Vec<Arc<KindList>>>,
}

impl Loaded {
    pub fn new(image: Image, folder: PathBuf) -> Result<Loaded, String> {
        let explain = |e: std::io::Error| format!("this system does not allow the program's code to run: {e}");
        let memory = if image.code.is_empty() {
            None
        } else {
            // It is never both writable and executable.
            let mut memory = memmap2::MmapMut::map_anon(image.code.len()).map_err(explain)?;
            memory.copy_from_slice(&image.code);
            let memory = memory.make_exec().map_err(explain)?;
            forget_old_code(&memory);
            Some(memory)
        };
        let mut loaded = Loaded { image, folder, constants: Vec::new(), memory, kinds: Mutex::default() };
        loaded.read_constants();
        Ok(loaded)
    }

    /// Notes the values of the constants in the image.
    pub fn read_constants(&mut self) {
        self.constants = self.image.constants.iter().map(|c| c.value.as_ref().and_then(|v| Plain::new(&v.value()))).collect();
    }

    /// The value of a constant, if the compiler computed it.
    pub fn constant<'a>(&self, id: usize) -> Option<Value<'a>> {
        let value = self.constants.get(id)?.as_ref()?.value();
        // SAFETY: it came out of `Frozen`, where nothing refers to anything else, so its lifetime means nothing.
        Some(unsafe { std::mem::transmute::<Value<'static>, Value<'a>>(value) })
    }

    pub fn code(&self, id: CodeId) -> Entry {
        let memory = self.memory.as_ref().expect("a program with code");
        let address = &memory[self.image.offsets[id as usize] as usize];
        // SAFETY: the code generator put a function of this type there, and the memory lives as long as `self`.
        unsafe { std::mem::transmute::<*const u8, Entry>(address) }
    }

    /// The number of a list of number types. It is 0 for an empty one.
    pub fn add_kinds(&self, list: KindList) -> u32 {
        if list.is_empty() {
            return 0;
        }
        let mut all = self.kinds.lock().unwrap_or_else(|e| e.into_inner());
        let place = all.iter().position(|known| **known == list).unwrap_or_else(|| {
            all.push(Arc::new(list));
            all.len() - 1
        });
        place as u32 + 1
    }

    /// The number type that a type stands for in code with these number types.
    pub fn kind_of<'t>(&self, ty: &'t Ty, kinds: u32) -> Option<&'t Ty> {
        let Ty::Param(name) = ty else { return Some(ty) };
        let list = self.kinds.lock().unwrap_or_else(|e| e.into_inner()).get((kinds as usize).checked_sub(1)?)?.clone();
        list.iter().find(|(n, _)| self.image.names[*n as usize] == *name).map(|(_, ty)| *ty)
    }
}

/// The one copy of a number type that lives for ever.
pub(crate) fn number_type(ty: &Ty) -> Option<&'static Ty> {
    static NUMBERS: [Ty; 11] = [
        Ty::Int,
        Ty::Float,
        Ty::Decimal,
        Ty::Sized("Int8"),
        Ty::Sized("Int16"),
        Ty::Sized("Int32"),
        Ty::Sized("Int64"),
        Ty::Sized("UInt8"),
        Ty::Sized("UInt16"),
        Ty::Sized("UInt32"),
        Ty::Sized("UInt64"),
    ];
    NUMBERS.iter().find(|n| *n == ty)
}

/// Some processors keep a copy of what was at an address before.
#[cfg(target_arch = "aarch64")]
fn forget_old_code(memory: &[u8]) {
    const LINE: usize = 16;
    let (start, end) = (memory.as_ptr() as usize, memory.as_ptr() as usize + memory.len());
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn FlushInstructionCache(process: *mut std::ffi::c_void, start: *const std::ffi::c_void, length: usize) -> i32;
        }
        let _ = (LINE, end);
        // SAFETY: the range is the memory that was just written.
        unsafe { FlushInstructionCache(GetCurrentProcess(), start as *const _, memory.len()) };
    }
    #[cfg(not(windows))]
    // SAFETY: these instructions only affect caches, for memory that exists.
    unsafe {
        use std::arch::asm;
        for at in (start & !(LINE - 1)..end).step_by(LINE) {
            asm!("dc cvau, {}", in(reg) at);
        }
        asm!("dsb ish");
        for at in (start & !(LINE - 1)..end).step_by(LINE) {
            asm!("ic ivau, {}", in(reg) at);
        }
        asm!("dsb ish", "isb");
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn forget_old_code(_: &[u8]) {}
