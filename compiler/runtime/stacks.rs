//! Stacks for tasks that take turns on one thread, and how to change from one to another.

use std::ptr::null_mut;

unsafe extern "C" {
    /// Goes on at the stack address `to`, and notes in `from` where to come back.
    fn invar_switch(from: *mut usize, to: usize);
    fn mmap(at: *mut u8, size: usize, protection: i32, flags: i32, file: i32, offset: i64) -> *mut u8;
    fn munmap(at: *mut u8, size: usize) -> i32;
    fn mprotect(at: *mut u8, size: usize, protection: i32) -> i32;
}

// Only what a function has to leave as it was needs saving.
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".globl invar_switch",
    ".hidden invar_switch",
    "invar_switch:",
    "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
    "mov [rdi], rsp",
    "mov rsp, rsi",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
    "ret",
);
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".globl invar_switch",
    ".hidden invar_switch",
    "invar_switch:",
    "sub sp, sp, #160",
    "stp x19, x20, [sp, #0]", "stp x21, x22, [sp, #16]", "stp x23, x24, [sp, #32]", "stp x25, x26, [sp, #48]", "stp x27, x28, [sp, #64]",
    "stp x29, x30, [sp, #80]", "stp d8, d9, [sp, #96]", "stp d10, d11, [sp, #112]", "stp d12, d13, [sp, #128]", "stp d14, d15, [sp, #144]",
    "mov x9, sp", "str x9, [x0]",
    "mov sp, x1",
    "ldp x19, x20, [sp, #0]", "ldp x21, x22, [sp, #16]", "ldp x23, x24, [sp, #32]", "ldp x25, x26, [sp, #48]", "ldp x27, x28, [sp, #64]",
    "ldp x29, x30, [sp, #80]", "ldp d8, d9, [sp, #96]", "ldp d10, d11, [sp, #112]", "ldp d12, d13, [sp, #128]", "ldp d14, d15, [sp, #144]",
    "add sp, sp, #160",
    "ret",
);
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
compile_error!("tasks need code for this processor");

/// The system gives memory only for the part that is used.
pub(super) struct Stack {
    start: *mut u8,
    size: usize,
}

/// Running into this much at the end stops the program instead of changing other memory.
const GUARD: usize = 65536;

impl Stack {
    pub(super) fn new(size: usize) -> Result<Stack, std::io::Error> {
        const READ_WRITE: i32 = 3;
        const PRIVATE: i32 = 2;
        #[cfg(target_os = "linux")]
        const OWN: i32 = 0x20 | 0x4000; // MAP_ANONYMOUS | MAP_NORESERVE
        #[cfg(not(target_os = "linux"))]
        const OWN: i32 = 0x1000; // MAP_ANON
        let start = unsafe { mmap(null_mut(), size, READ_WRITE, PRIVATE | OWN, -1, 0) };
        if start as isize == -1 {
            return Err(std::io::Error::last_os_error());
        }
        unsafe { mprotect(start, GUARD, 0) };
        Ok(Stack { start, size })
    }
    pub(super) fn top(&self) -> usize {
        self.start as usize + self.size
    }
    /// Prepares the stack so that the first change to the address it gives starts `run`, which never returns.
    pub(super) fn prepare(&self, run: extern "C" fn() -> !) -> usize {
        let run = run as *const () as usize;
        unsafe {
            #[cfg(target_arch = "x86_64")]
            {
                // Six registers, the address to go to, and room so that the stack looks as it does after a call.
                let at = (self.top() - 64) as *mut usize;
                at.write_bytes(0, 8);
                at.add(6).write(run);
                at as usize
            }
            #[cfg(target_arch = "aarch64")]
            {
                let at = (self.top() - 160) as *mut usize;
                at.write_bytes(0, 20);
                at.add(11).write(run);
                at as usize
            }
        }
    }
}
impl Drop for Stack {
    fn drop(&mut self) {
        unsafe { munmap(self.start, self.size) };
    }
}

/// Goes on with other code on this thread, until that changes back.
pub(super) unsafe fn change(from: *mut usize, to: usize) {
    unsafe { invar_switch(from, to) };
}
