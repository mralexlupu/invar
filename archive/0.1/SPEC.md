# Newlang: draft specification 0.1

"Newlang" and the `.nl` extension are placeholders. Nothing here is implemented yet.

**Promise:** if it compiles, it has no null crashes and no data races, and you can learn it in a weekend.
**First target:** desktop apps on Windows, macOS and Linux, shipped as one native executable.
**Not a target:** kernels, hard real-time, embedded devices.

## 1. Basics
- Source is UTF-8. A file is a module. Items are private unless marked `pub`.
- A newline ends a statement; there are no semicolons. A statement continues if the line ends in an
  operator, a comma or an open bracket, or if the next line starts with `.`.
- `let` binds immutably and `var` mutably. Every binding is initialized. Module level allows only `let`,
  and its value must be sendable (section 6).
- Function signatures are fully typed; types inside bodies are inferred.
- A block's value is its last expression. `if` and `match` are expressions.
- Arguments are positional or labelled. After the first labelled argument, all must be labelled.
- Strings are immutable UTF-8 and interpolate: `"Hello {name}"`. A literal brace is `\{`.
- `|x| expr` is a closure.

## 2. Types
- `Bool`, `String`, `Char`, `Unit`, `Int` (64-bit), `Float` (64-bit), and sized numbers such as `Int32`, `UInt8`.
- No implicit conversions and no truthiness. Conversions that can fail return an optional.
- Integer overflow panics. Wrapping arithmetic is explicit: `+%`, `-%`, `*%`.
- `T?` is an optional: `Some(value)` or `None`. Unwrap with `match`, `if let`, `let ... else` or `??`.
  `let ... else` also accepts a `Result`, which explicitly discards the error.
- Tuples: `(Int, String)`.

### Three kinds of declaration
| Kind | Semantics | Use for |
|---|---|---|
| `struct` | Immutable value, compared by content | Data |
| `enum` | Value with one of several variants | Alternatives |
| `object` | Shared reference with identity; may have `var` fields | State |

- Update a struct by making a new one: `user with { name: "Ana" }`.
- There is no inheritance.
- Where the type is known, a variant can be shortened to `.NotFound(id)`. `Some`, `None`, `Ok` and `Err`
  are always in scope.

### Collections
`List<T>`, `Map<K, V>` and `Set<T>` are truly immutable. `MutList<T>`, `MutMap<K, V>` and `MutSet<T>` are
objects. `.freeze()` copies a mutable collection into an immutable one.
List literals accept `for`, `if` and `if let` elements: `[for u in users => u.name]`, `[a, if show => b]`.

## 3. Pattern matching
`match` must be exhaustive. Patterns are variants, literals, tuples, bindings and `_`, with optional `if` guards.

## 4. Errors
- Recoverable failures return `Result<T, E>`. Ignoring a `Result` is a compile error; discard with `let _ =`.
- `expr?` returns early on `Err`, or on `None` in a function that returns an optional.
- `?` converts an error only when the target enum has exactly one variant marked `from` for that type:
  `Io(from IoError)`. No other conversion happens.
- A panic means a bug. It runs the crash handler and ends the process; it cannot be caught.
- `defer` runs at the end of the block. `use f = File.open(path)?` closes `f` at the end of the block.

## 5. Generics and traits
`fn largest<T: Ord>(items: List<T>) -> T?`. Traits are implemented with `impl Trait for Type`.
Static dispatch is the default; `dyn Trait` is dynamic. There is no specialization and there are no textual macros.
Structs and enums get equality, hashing, ordering and debug output when all their parts support them.

## 6. Concurrency
- Blocking calls suspend a lightweight task, not an OS thread. There is no `async`.
- Every task belongs to a `scope`. A scope waits for its tasks; leaving early cancels them.
- A **domain** is a group of tasks that run one at a time. Each object belongs to the domain that created it.
  - `s.start(f)` runs in the same domain, so it may use the domain's objects.
  - `s.spawn(f)` runs in parallel in a new domain. Its captures and result must be **sendable**.
- Sendable: numbers, strings, structs, enums and immutable collections whose parts are all sendable, closures whose
  captures are, and `Channel` ends, `Mutex` and `Atomic`. Objects and captured `var` bindings are not.
- `Mutex<T>` requires a sendable `T`.

This rules out data races without a borrow checker. It does not rule out deadlocks or logic races: within a
domain, object state can change across any call that suspends.

## 7. Desktop UI
- The UI is one domain. Event handlers are tasks in it, so waiting on a file does not freeze the window.
  Heavy computation does, and belongs in `spawn`.
- State lives in objects. A view is a function from state to a `View` tree. After a handler finishes or suspends,
  the view is re-run and the difference is applied.
- The toolkit draws its own widgets. Keyboard use, input methods and screen readers are required for 1.0.
- The garbage collector must be concurrent. Provisional goal: pauses under 2 ms with a 500 MB heap.

## 8. C interop
`extern "C"` declares foreign functions. Calling one requires `unsafe`, and the guarantees above then depend on
the wrapper being correct. Foreign calls that may block are marked `@blocking` and run on a separate thread.

## 9. Open questions
1. Should the compiler flag object state that is read before a suspending call and used after it?
2. Can view functions be prevented from changing state without adding an effect system?
3. Copying large data between domains: is a checked "move" needed for things like image buffers?
4. How are generics compiled: a copy per type (fast code) or shared (fast builds)?
5. How do packages declare that they use `unsafe`?
