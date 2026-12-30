# Newlang: draft specification 0.2

"Newlang" and the `.nl` extension are placeholders. Nothing here is implemented yet.

**Promise:** if it compiles, it has no null crashes and no data races, and you can learn it in a weekend.
**First target:** desktop apps on Windows, macOS and Linux, shipped as one native executable.
**Not a target:** kernels, hard real-time, embedded devices.

**Rules for the design itself**
1. One obvious way to do each thing.
2. The whole language fits in a 30-page guide.
3. A new feature must replace something or remove a common bug.

## 1. Files and names
- Source is UTF-8. A file is a module. Items are private unless marked `pub`.
- The entry file may contain statements, which run from top to bottom. Their names are not visible inside
  functions. Other files contain only declarations.
- `const LIMIT = 10` declares a module-level constant. There are no global variables.
- Standard modules (`fs`, `json`, `ui`, `env`, `hash`) and widgets need no import. `import notes.storage`
  brings in your own module.
- A newline ends a statement. It continues if the line ends in an operator, a comma or an open bracket, or if the
  next line starts with `.`.

## 2. Constants and variables
- `x = 5` declares a constant. `var x = 5` declares a variable. A type may be added: `x: Int = 5`.
- If `x` is already a variable or `var` field in scope, `x = 5` assigns to it. If it is a constant, that is an error.
- Shadowing is an error, including a local or parameter that hides a field. Unused names are errors.
- Ignoring a returned value is an error, except for a `Task`. Discard with `_ = f()`.

## 3. Types
- `Bool`, `String`, `Char`, `Unit`, `Int` (64-bit), `Float` (64-bit), and sized numbers such as `Int32`, `UInt8`.
  Number literals take the type the context expects.
- No implicit number conversions and no truthiness. Conversions that can fail return an optional.
- Boolean operators are `and`, `or` and `not`. `and` and `or` skip the right side when the left decides the result.
- Integer overflow panics. Wrapping arithmetic is explicit: `+%`, `-%`, `*%`.
- Strings are immutable and interpolate: `"Hello {name}"`. A literal brace is `\{`.
- `type UserId = distinct Int` creates a separate type. Build it with `UserId(5)` and read it with `.value`.

| Declaration | Meaning | Use for |
|---|---|---|
| `data` | Immutable value, compared by content | Data and errors |
| `enum` | Value with one of several variants | Alternatives |
| `object` | Shared reference with identity; may have `var` fields | State |

- Fields may have defaults: `data Todo { text: String, done = false }`. There is no inheritance.
- `config with { size: 14 }` makes a changed copy.
- `name => expression` inside a declaration is a computed property. It is read without parentheses.
- Where the type is known, a variant can be written `.Circle(2.0)`.
- `==` compares values. It is not defined for objects; use `same(a, b)`.

### Optionals
- `T?` holds a `T` or `none`. A `T` is accepted wherever a `T?` is expected.
- After a check against `none`, including one earlier in the same `and` or `or`, a constant or an uncaptured local variable is treated as a `T`. Fields are not,
  because another task may change them; copy the field to a constant first.
- `a?.b` continues only if `a` is present. `a ?? b` supplies a fallback, which may be `return`, `fail`,
  `continue` or `break`.
- Nested optionals (`T??`) do not exist. A type parameter never stands for an optional, so a map cannot hold
  optional values.

### Collections
- `[T]` is a list, `[K: V]` a map (empty: `[:]`) and `Set<T>` a set. All are immutable values.
- Assigning through a `var` replaces the value it holds: `counts[word] = 1`, `items += [item]`, `todo.done = true`.
  Lists and maps share structure internally, so this does not copy the whole collection.
- `list[i]` panics when out of range; `list.get(i)` returns an optional. `map[key]` returns an optional.
- `for var item in items` allows assignment to `item`, which replaces that element of `items`.
- `Buffer<T>` is a mutable, contiguous object for performance-critical code.

## 4. Functions
- `func area(r: Float): Float { ... }`. Parameters always state their type.
- Private functions may omit the return type, errors and purity; the compiler infers them. `pub` functions must state
  them. Recursive functions must state the return type.
- Function bodies use `return`. A single expression can be written `func double(x: Int) => x * 2`.
- `x => expr` and `(a, b) => { ... }` are closures. A function's name without parentheses is a function value.
- Arguments are positional or labelled. After the first labelled argument, all must be labelled.
- `if` and `match` can be used as values; each branch's value is its last expression.
- `match` must cover every case. Patterns are variants, literals, tuples, names, `name: Type` and `_`, with optional
  `if` guards.

### Purity
A pure function changes nothing outside itself and does no input or output. It may read object state.
The compiler infers purity for private functions; `pub pure func` promises it to callers. Views must be pure.

## 5. Errors
- `func load(): Config fails IoError | JsonError`. Any `data` or `enum` value can be an error: `fail BadSize(3)`.
- A call that can fail must be marked with `try` or handled with `catch`.
  - `try f()` passes the error to the caller. Error types combine; no conversion is needed.
  - `f() catch fallback` supplies a value, or leaves with `return`, `fail`, `continue` or `break`.
  - `f() catch e { ... }` handles the error. The block leaves, or its last expression is the value.
- An error that leaves a UI event handler goes to the window's `on_error`, which shows a dialog by default.
  One that leaves the entry file is printed, and the process exits with code 1.
- A panic means a bug. It runs the crash handler and ends the process; it cannot be caught.
- `defer` runs at the end of the block. `use f = try fs.open(path)` closes `f` at the end of the block.

## 6. Generics and traits
- `func largest<T: Ord>(items: [T]): T?`.
- A type lists its traits: `data Book: Describe { ... }`. `extend Type: Trait { ... }` adds one to a type you cannot
  edit; you must own the type or the trait.
- A trait can be used as a type, as in `[Describe]`; calls are then dispatched at run time.
- Values and enums get equality, hashing and debug output when all their parts support them.

## 7. Concurrency
- Blocking calls suspend a lightweight task, not an OS thread. There is no `async`.
- Every task belongs to a `scope`. A scope waits for its tasks; leaving early cancels them. If a task fails, the
  others are cancelled and the error leaves the scope.
- A **domain** is a group of tasks that run one at a time. Each object belongs to the domain that created it.
  - `s.start(f)` runs in the same domain, so it may use the domain's objects.
  - `s.spawn(f)` runs in parallel in a new domain. Its captures and result must be **sendable**.
- Sendable: numbers, strings, `data`, enums and collections whose parts are all sendable, closures whose captures are,
  and channel ends, `Mutex` and `Atomic`. Objects and captured variables are not.
- `Mutex<T>` requires a sendable `T`.

This rules out data races. It does not rule out deadlocks or logic races: within a domain, object state can change
across any call that suspends.

## 8. Desktop UI
- `view` declares a pure function whose body lists widgets. An object's unnamed `view { ... }` is what
  `ui.run(title, object)` displays. A named one, `view row(todo: Todo) { ... }`, is reusable.
- Only views can contain widget blocks such as `Column { ... }`. `if`, `for`, `match` and constants work inside them.
- `Row` and `Column` stack widgets, `width` and `height` fix a size, and `grow` takes the leftover space.
- `bind: place` connects a widget to a variable field, or part of one, in both directions. If a bound list element
  has been replaced since the view ran, the write is dropped and the view runs again.
- The UI is one domain. Handlers are tasks in it, so waiting on a file does not freeze the window. Heavy computation
  does, and belongs in `spawn`. `ui.start(f)` starts a UI task that is cancelled when the window closes.
- After a handler finishes or suspends, the view re-runs and the difference is applied. Widgets in a `for` are matched
  by position unless they have a `key:`.
- The toolkit draws its own widgets. Keyboard use, input methods and screen readers are required for 1.0.
- The garbage collector must be concurrent. Provisional goal: pauses under 2 ms with a 500 MB heap.

## 9. Tests
`test "name" { ... }` runs once. `test "name" for x: Int, y: Int { ... }` runs with many generated inputs and reports
the smallest failing case it finds. Tests live beside the code they cover.

## 10. C interop
`extern "C"` declares foreign functions. Calling one requires `unsafe`, and the guarantees above then depend on the
wrapper being correct. Foreign calls that may block are marked `@blocking` and run on a separate thread.

## 11. Decided against
- **Pipelines (`|>`):** in the samples, method chains and named steps always covered the need.
- **List comprehensions:** `map` and `filter` already do this.
- **Separate mutable lists and maps:** assignment through `var` replaces them.
- **Deferred:** units of measure, compile-time evaluation, query syntax.

## 12. Open questions
1. `x = 5` can mean "declare" or "assign". Are the unused-name and shadowing errors enough to catch mistakes?
2. Should the compiler flag object state that is read before a suspending call and used after it?
3. Copying is avoided for lists, but do large image buffers need a checked "move" between domains?
4. Are generics compiled as a copy per type (fast code) or shared (fast builds)?
5. How do packages declare that they use `unsafe`?
6. Are structure-sharing lists fast enough to be the default, given slower indexing than arrays?
