//! What `sorrel build --library` makes of a program: functions that C can call, and the calls that come in through them.
//!
//! Every call gets a machine of its own, so it starts from nothing and leaves nothing behind. Calls can come from any
//! thread, several at the same time, and from C code that the program itself has called.

use crate::ast::{ItemKind, ResultType, Visibility};
use crate::check::{Program, TypeInfo};
use crate::diag::{Diag, Span};
use crate::foreign::{CShape, CType, Role, c_type};
use crate::run::{Machine, Stop};
use crate::sources::Sources;
use crate::tasks::Hub;
use crate::types::Ty;
use crate::{Compiled, MAX_LIBRARY_STACK, TASK_STACK};
use corosensei::stack::DefaultStack;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// A function of the program that C can call.
#[derive(Serialize, Deserialize)]
pub(crate) struct Export {
    pub name: String,
    /// Its place among the functions of the program.
    pub function: usize,
    pub params: Vec<Ty>,
    pub result: Ty,
    pub span: Span,
}

/// Names that a C or C++ compiler does not take for a function.
const KEYWORDS: &[&str] = &[
    "alignas", "alignof", "and", "and_eq", "asm", "auto", "bitand", "bitor", "bool", "break", "case", "catch", "char", "class",
    "compl", "concept", "const", "consteval", "constexpr", "constinit", "continue", "decltype", "default", "delete", "do", "double",
    "else", "enum", "explicit", "export", "extern", "false", "float", "for", "friend", "goto", "if", "inline", "int", "long",
    "main", "mutable", "namespace", "new", "noexcept", "not", "not_eq", "nullptr", "operator", "or", "or_eq", "private",
    "protected", "public", "register", "requires", "restrict", "return", "short", "signed", "sizeof", "static", "struct",
    "switch", "template", "this", "throw", "true", "try", "typedef", "typeid", "typename", "typeof", "union", "unsigned",
    "using", "virtual", "void", "volatile", "while", "xor", "xor_eq",
];
/// What the names of the library's own functions start with.
const RESERVED: &str = "sorrel_";

/// The `pub ext` functions of the first file, or why C cannot call them.
pub(crate) fn exports(sources: &Sources, program: &Program) -> Result<Vec<Export>, Vec<Diag>> {
    let (mut found, mut errors) = (Vec::new(), Vec::new());
    for item in &sources.modules[0].file.items {
        if let ItemKind::Stmt(stmt) = &item.kind
            && !program.asserts.iter().any(|a| a.span == stmt.span)
        {
            errors.push(Diag::new(item.span, "a library has no statements outside functions, because nothing starts it").help("move this into a `pub ext` function"));
            break;
        }
    }
    if program.has_window {
        errors.push(Diag::new(Span::default(), "a library cannot open windows, because they belong to the program that uses it").help("remove the call of `ui.run`"));
    }
    for (id, info) in program.functions.iter().enumerate() {
        let (decl, span) = (info.decl, info.decl.name.span);
        if !info.is_in_first_file() || info.visibility != Visibility::External || info.owner.is_some() || info.foreign.is_some() {
            continue;
        }
        let Some(signature) = &info.signature else { continue };
        let name = decl.name.text.clone();
        let before = errors.len();
        if !signature.generics.is_empty() {
            errors.push(Diag::new(span, format!("C cannot call `{name}`, because it has type parameters")).help("write a function for each type that C needs"));
            continue;
        }
        if !signature.fails.is_empty() {
            errors.push(Diag::new(span, format!("C cannot call `{name}`, because C cannot handle its errors")).help("catch them in the function, and give back something that says what went wrong"));
        }
        if KEYWORDS.contains(&name.as_str()) || name.starts_with(RESERVED) {
            errors.push(Diag::new(span, format!("a library cannot have a function named `{name}`, because the name means something else there")).help("rename it"));
        }
        for (param, known) in decl.params.iter().zip(&signature.params) {
            if let Err(problem) = shape(&program.types, &known.ty, Role::CallbackParam) {
                errors.push(Diag::new(param.ty.span, format!("C cannot pass `{}` to `{name}`", param.name.text)).help(problem));
            }
        }
        if let Err(problem) = shape(&program.types, &signature.result, Role::LibraryResult) {
            let at = if let ResultType::Type(ty) = &decl.result { ty.span } else { span };
            errors.push(Diag::new(at, format!("C cannot take the result of `{name}`")).help(problem));
        }
        if errors.len() == before {
            found.push(Export { name, function: id, params: signature.params.iter().map(|p| p.ty.clone()).collect(), result: signature.result.clone(), span });
        }
    }
    if found.is_empty() && errors.is_empty() {
        errors.push(Diag::new(Span::default(), "this library would be empty").help("write `pub ext` before the functions of this file that others can call"));
    }
    if errors.is_empty() { Ok(found) } else { Err(errors) }
}

/// How a type is passed between C and a function of the library.
fn shape(types: &[TypeInfo], ty: &Ty, role: Role) -> Result<(CType, CShape), String> {
    let ty = c_type(types, ty, role)?;
    let shape = ty.shape().ok_or("`data` cannot be part of a library's functions yet; pass its fields one by one")?;
    Ok((ty, shape))
}

impl Export {
    /// The parameters and the result, as C sees them.
    pub fn shapes(&self, types: &[TypeInfo]) -> (Vec<CShape>, CShape) {
        let known = |ty, role| shape(types, ty, role).expect("checked when it was compiled").1;
        (self.params.iter().map(|ty| known(ty, Role::CallbackParam)).collect(), known(&self.result, Role::LibraryResult))
    }
}

/// What C includes to use the library.
pub(crate) fn header(sources: &Sources, types: &[TypeInfo], exports: &[Export]) -> String {
    let c_name = |shape: CShape, is_result: bool| match shape {
        CShape::Void => "void ".to_string(),
        CShape::Sized(name) => format!("{}_t ", name.to_ascii_lowercase()),
        CShape::Float => "double ".into(),
        CShape::Bool => "bool ".into(),
        CShape::Text => if is_result { "char *" } else { "const char *" }.into(),
        CShape::Pointer => "void *".into(),
    };
    let mut out = String::from(
        "#pragma once\n\n#include <stdbool.h>\n#include <stdint.h>\n\n#ifdef __cplusplus\nextern \"C\" {\n#endif\n\n\
         /* Text is UTF-8 and ends in a zero byte. An argument is used only during the call. */\n\n\
         /* Frees text that a function below gave. NULL is fine. */\nvoid sorrel_free(char *text);\n",
    );
    for export in exports {
        let decls = sources.modules[0].file.items.iter().filter_map(|i| if let ItemKind::Function(f) = &i.kind { Some(f) } else { None });
        let Some(decl) = decls.into_iter().find(|f| f.name.span == export.span) else { continue };
        let (params, result) = export.shapes(types);
        let named = |name: &str| if KEYWORDS.contains(&name) { format!("{name}_") } else { name.into() };
        let given: Vec<_> = decl.params.iter().zip(params).map(|(p, shape)| format!("{}{}", c_name(shape, false), named(&p.name.text))).collect();
        let written = decl.params.iter().map(|p| format!("{} {}", p.ty.text(), p.name.text)).collect::<Vec<_>>().join(", ");
        let gives = match &decl.result {
            ResultType::Type(ty) => ty.text(),
            ResultType::Void => "void".into(),
            ResultType::Inferred => "func".into(),
        };
        let given = if given.is_empty() { "void".into() } else { given.join(", ") };
        out.push_str(&format!("\n/* {gives} {}({written}) */\n{}{}({given});\n", export.name, c_name(result, true), export.name));
    }
    out.push_str("\n#ifdef __cplusplus\n}\n#endif\n");
    out
}

// ---------------------------------------------------------------- Inside the library

/// Where the program is: how far from here, and its length. `sorrel build --library` writes this into the file.
// It has a section of its own, so that it can be found there. It does not start as zeros, because the file would have no
// room for those. It is not exported: then the system could take that of another library for this one.
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".sorrel"))]
static PLACE: [AtomicU64; 2] = [AtomicU64::new(1), AtomicU64::new(0)];

/// Ends the whole process, because C has no way to notice that a result is not one.
fn stop(problem: &str) -> ! {
    let _ = std::io::stdout().flush();
    eprintln!("{problem}");
    std::process::abort()
}

fn program() -> &'static Compiled {
    static PROGRAM: OnceLock<Compiled> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let [distance, length] = [0, 1].map(|i| PLACE[i].load(Ordering::Relaxed) as usize);
        if length == 0 {
            stop("error: this library has no program in it");
        }
        let start = (&raw const PLACE).cast::<u8>().wrapping_add(distance);
        // SAFETY: `sorrel build` put the program there, and the system has loaded it with the rest of the library.
        let bytes = unsafe { std::slice::from_raw_parts(start, length) };
        Compiled::from_bytes(bytes, own_folder()).unwrap_or_else(|problem| stop(&format!("error: {problem}")))
    })
}

/// Where this library is, which is where the libraries are that it uses itself.
#[cfg(unix)]
fn own_folder() -> PathBuf {
    use std::ffi::{CStr, c_int};
    use std::os::unix::ffi::OsStrExt;
    #[repr(C)]
    struct Info {
        file: *const c_char,
        base: *mut c_void,
        symbol: *const c_char,
        address: *mut c_void,
    }
    unsafe extern "C" {
        fn dladdr(address: *const c_void, info: *mut Info) -> c_int;
    }
    let mut info = Info { file: std::ptr::null(), base: std::ptr::null_mut(), symbol: std::ptr::null(), address: std::ptr::null_mut() };
    // SAFETY: it only fills in `info`, and the name stays as long as the library is loaded.
    let file = unsafe {
        if dladdr((&raw const PLACE).cast(), &mut info) == 0 || info.file.is_null() {
            return PathBuf::new();
        }
        CStr::from_ptr(info.file)
    };
    let file = std::path::Path::new(std::ffi::OsStr::from_bytes(file.to_bytes()));
    std::path::absolute(file).ok().and_then(|p| p.parent().map(Into::into)).unwrap_or_default()
}

/// `sorrel build --library` works only on Linux so far.
#[cfg(not(unix))]
fn own_folder() -> PathBuf {
    PathBuf::new()
}

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(address: *mut c_void);
}

/// Frees text that a function of the library gave.
///
/// # Safety
/// `text` is NULL or came from a function of a library that Sorrel made, and nothing uses it any more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sorrel_free(text: *mut c_char) {
    // SAFETY: `give` got it from `malloc`.
    unsafe { free(text.cast()) }
}

/// What every function of a library calls. `index` says which one it is.
///
/// # Safety
/// `args` are as many numbers as it has parameters, each with the bytes of one argument at its start, and `result` has
/// room for one. The arguments are what the function's declaration in C says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sorrel_call(index: u32, args: *const u64, result: *mut u64) {
    thread_local! {
        /// Stacks for the next calls on this thread. There are several only if C code inside one call makes another.
        static STACKS: RefCell<Vec<DefaultStack>> = const { RefCell::new(Vec::new()) };
    }
    let program = program();
    // While the thread ends, there is nowhere to keep them.
    let kept = STACKS.try_with(|all| all.borrow_mut().pop()).ok().flatten();
    // The caller's own stack may be small, and how much of it is left is not known.
    let mut stack = kept.unwrap_or_else(|| DefaultStack::new(TASK_STACK).unwrap_or_else(|e| stop(&format!("error: there is no memory for a stack: {e}"))));
    // SAFETY: the caller promises the same.
    corosensei::on_stack(&mut stack, || unsafe { call(program, index, args, result) });
    let _ = STACKS.try_with(|all| all.borrow_mut().push(stack));
}

/// # Safety
/// As for `sorrel_call`.
unsafe fn call(program: &Compiled, index: u32, args: *const u64, result: *mut u64) {
    let image = &program.0.image;
    let export = &image.exports[index as usize];
    let wrong = |problem: String| Stop::Crash(Box::new(Diag::new(export.span, problem)));
    let known = |ty, role| c_type(&image.types, ty, role).expect("checked when it was compiled");

    let (link, ends) = crate::ui::connect(Hub::new());
    // There is nobody to show windows.
    drop(ends);
    let mut out = std::io::stdout();
    let names = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    let mut machine = Machine::new(&program.0, names, Arc::new(Mutex::new(&mut out)), link);
    machine.limit_stack(MAX_LIBRARY_STACK);

    let given: Result<Vec<_>, String> = export.params.iter().enumerate().map(|(i, ty)| {
        // SAFETY: the caller promises that the argument is there, and that text in it is text.
        unsafe { known(ty, Role::CallbackParam).take(std::slice::from_raw_parts(args.add(i).cast(), 8), false) }
    }).collect();
    let done = match given {
        Ok(mut given) => machine.call_declared(export.function, None, &mut given, 0, export.span),
        Err(problem) => Err(wrong(format!("C calls `{}` wrongly: it {problem}", export.name))),
    };
    let done = done.and_then(|value| match known(&export.result, Role::LibraryResult).give_back(&value, copy) {
        Ok(number) => Ok(number),
        Err(problem) => Err(wrong(format!("the result of `{}` cannot go to C: {problem}", export.name))),
    });
    let (number, problem) = match done {
        Ok(number) => (number, None),
        Err(reason) => {
            let problem = crate::testing::problem(&machine, reason, &format!("`{}`", export.name));
            (0, Some(problem.unwrap_or_else(|| Diag::new(export.span, format!("`{}` was stopped", export.name)))))
        }
    };
    // This also saves and closes stores.
    if let Some(problem) = machine.finish(problem) {
        stop(&image.render(&problem));
    }
    // SAFETY: the caller promises that there is room.
    unsafe { *result = number };
}

/// Text that C can keep, and frees with `sorrel_free`.
fn copy(text: &str) -> usize {
    // SAFETY: there is room for the text and the zero after it.
    unsafe {
        let to: *mut u8 = malloc(text.len() + 1).cast();
        if to.is_null() {
            stop("error: there is no memory for the result");
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), to, text.len());
        *to.add(text.len()) = 0;
        to as usize
    }
}
