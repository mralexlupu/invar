# Invar: draft specification 0.3

Invar is short for "invariant": a condition that always holds. Source files end in `.invar`.
The name is a working name until a trademark check is done. So far a parser, most of the type checker and an interpreter exist.

**Purpose:** describe your business, and get a safe desktop app.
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
- `const Int LIMIT = 10` declares a module-level constant, visible to the whole file. There are no global variables.
- Standard modules (`fs`, `json`, `ui`, `env`, `hash`) and widgets need no import. `import notes.storage`
  brings in your own module, from `notes/storage.invar` in the folder of the entry file. Imports come first in a file.
- An import makes every `pub` item of the module usable by its name, or with the module in front: `load()` or
  `storage.load()`. A file's own names win over imported ones. If two modules have the same name, using it needs the
  module in front. A name imported by a module is not passed on to those who import it.
- Files may import each other. The entry file cannot be imported, and an unknown module is a compile error.
- Members are usable wherever their type is; `pub` is only for items. A `pub` item mentions only types that are `pub`.
- `extend` applies to the whole program, whichever file it is in. A type cannot get two members with the same name.
- `invar test app.invar` also runs the tests of the modules. Stores in one program have different names, and so do the
  types that one store saves.
- Types and enum variants start with a capital and contain a lowercase letter, or are a single capital: `Invoice`, `T`.
  Module constants are all capitals. Every other name starts with a lowercase letter. The compiler enforces this,
  because it uses the difference to tell a type from a value.
- A newline ends a statement. It continues if the line ends in an operator, a comma or an open bracket, or if the
  next line starts with `.` and a lowercase name. Newlines inside `( )` and `[ ]` are ignored.

## 2. Variables and constants

| Written | Meaning |
|---|---|
| `String name` | Variable, starts as `""` |
| `String name = "Dan"` | Variable |
| `String? name` | Variable, starts as `none` |
| `String! name = "Dan"` | Constant |
| `String?! name = find()` | Constant, may be `none` |
| `var total = 5` | Variable, type inferred |
| `var! total = 5` | Constant, type inferred |

- Nothing is ever uninitialized. Leaving out the value means the type's default:

| Type | Default |
|---|---|
| Numbers | `0` |
| `Bool` | `false` |
| `String` | `""` |
| Lists, maps, sets | Empty |
| Any `T?` | `none` |
| Entities, `data`, enums, `Date`, distinct types, type parameters | None: a value is required |

- Constants, `var` and `var!` always need a value.
- `!` belongs to the declaration, not the type. It fixes which value the name holds; an entity held by a constant can
  still change.
- Parameters, loop names and `data` fields are always constant and take no `!`.
- Shadowing is an error, including a local or parameter that hides a field. Unused names are errors,
  unless they start with `_`. Your own names may replace those of the standard library.
- Ignoring a returned value is an error, except for a `Task` or the result of an action. Discard with `_ = f()`.

## 3. Types
- `Bool`, `String`, `Char`, `Int` (64-bit), `Float` (64-bit), and sized numbers such as `Int32`, `UInt8`.
- `Decimal` is an exact decimal number, for prices, weights and rates. It holds about 38 digits, with at most 28 decimals.
  - `+`, `-` and `*` give the exact result, also with a whole number in `*`. If that has too many digits, they panic.
  - There is no `/`, because most divisions never end: `a.divide(3, decimals: 2)` says where to stop.
  - `.round(2)` rounds. Halves round away from zero, here and in `divide`. `.percent(19)` is exact.
  - Zeros at the end are not kept: `12.50` is written `12.5`. `.to_text(decimals: 2)` gives `"12.50"`.
  - `n.to_decimal()` converts a whole number.
- `Date` is a calendar date: `Date(2027, 1, 15)`. `Date.today()` reads the clock.
- Number literals take the type the context expects, including `Decimal`.
- No other implicit conversions and no truthiness. Conversions that can fail return an optional.
- Integer overflow and dividing by zero panic. Whole-number division drops the remainder: `-7 / 2` is `-3`. Wrapping arithmetic is explicit: `+%`, `-%`, `*%`.
- Boolean operators are `and`, `or` and `not`. `and` and `or` skip the right side when the left decides the result.
- A `Char` is written `'a'`.
- Strings are immutable and interpolate: `"Hello {name}"`. A literal brace is `\{`.
- `Pointer` is an address that C code gave out (section 11).
- `type UserId = distinct Int` creates a separate type. Build it with `UserId(5)` and read it with `.value`.

| Declaration | Meaning | Use for |
|---|---|---|
| `data` | Immutable value, compared by content | Facts and errors |
| `enum` | Value with one of several variants | Alternatives |
| `entity` | Has identity and changes over time | Things, and the state of a window |
| `store` | Holds the entities a program keeps | Everything that is saved |

- There is no inheritance. Model roles as relationships: an `Employee` has a `person`.

### Objects and references
- Every value is an object, including numbers, and every type can have members.
- Names, fields, arguments and results hold references to objects. Assigning or passing one never copies the object.
- An argument refers to the caller's object, so calling an action on an entity parameter changes the caller's entity.
  A parameter is constant, so a function cannot make the caller's variable refer to something else.
- There are no pointers: no address-of, no dereference and no pointer arithmetic. `Pointer` is only a handle for C code.
- Each object counts the references to it and is freed when the last one goes.
- The compiler may store small immutable values, such as `Int` and `Bool`, directly and without a counter. A program
  cannot tell the difference, because they never change and have no identity.
- Objects that refer to each other in a circle never reach zero. A small collector finds and frees these, some time after
  they are last used. It looks only at objects that can be part of a circle, such as entities, closures and buffers, and never at
  text, numbers or plain `data`.
- So a program never manages memory. Files and other resources are closed with `use` or `defer`, not by freeing an object.

### data and enum
- `data Payment(Decimal amount, Date on)`. The header lists the fields. All must be supplied unless the header gives a
  default: `data Todo(String text, Bool done = false)`.
- An optional body holds computed properties and functions.
- `config with { size: 14 }` makes a changed copy.
- `Decimal total => net + vat` is a computed property. It states its type and is read without parentheses.
- Where the type is known, a variant can be written `.Circle(2.0)`.
- `==` compares `data` and enums by content, and entities by identity.
- Comparing two types that can never be equal, such as an `Invoice` and a `Customer`, is a compile error.

### Optionals
- `T?` holds a `T` or `none`. A `T` is accepted wherever a `T?` is expected.
- After a check against `none`, including one earlier in the same `and` or `or`, a constant or an uncaptured local is
  treated as a `T`. An entity's variable fields are not, because another task may change them; copy the field to a
  constant first.
- `a?.b` continues only if `a` is present. `a ?? b` supplies a fallback, which may be `return`, `fail`,
  `continue` or `break`.
- Nested optionals (`T??`) do not exist. A type parameter never stands for an optional, so a map cannot hold
  optional values.

### Collections
- `T[]` is a list, `Map<K, V>` a map and `Set<T>` a set. All are immutable values.
  Literals: `[1, 2]`, `["a": 1]`, and `[]` or `[:]` when empty. A list literal makes a set where a set is expected, as in
  `Set<Int> primes = [2, 3]`. Elsewhere, `items.to_set()` makes one from a list.
- A set holds each element once and remembers the order in which they were added, but sets with the same elements are
  equal in any order. Elements must be usable as map keys. `a + b` joins two sets and `a - b` leaves out what `b` has, so
  `seen += [word]` adds an element. `for` loops over a set directly.
- Collections cannot hold optionals. Leave missing values out instead.
- Assigning through a variable replaces the value it holds: `counts[word] = 1`, `items += [item]`,
  `todo.done = true`. Lists and maps share structure internally, so this does not copy the whole collection.
- `total += f()` calls `f` first and then reads `total`, so a change made while `f` was suspended is not lost.
- Lists are wide trees with unboxed elements, so `+` and `remove_at` are also fast. Small lists, and lists built in one
  go, are flat arrays. The compiler updates a local list in place when nothing else can see it.
  Provisional goal, to be benchmarked: looping within 1.5 times the cost of an array, random indexing within 4 times.
- `list[i]` panics when out of range; `list.get(i)` returns an optional. `map[key]` returns an optional.
- `for var item in items` allows assignment to `item`, which replaces that element of `items`.
- Library methods cover the usual queries: `map`, `filter`, `find`, `sort_by`, `sum`, `group_by` (a map from key to list)
  and `partition` (matching and not matching).
- `Buffer<T>` is a mutable, contiguous object for performance-critical code. `Buffer<Int>()` makes an empty one and
  `Buffer(items)` one with the elements of a list. `buffer[i] = x` changes an element, for everyone who has the buffer.
  - `add`, `add_all`, `remove_last`, `swap`, `resize(length, item)` and `clear` change it too. `get(i)` gives an optional.
  - `buffer.freeze()` turns it into a `T[]` without copying and leaves the buffer empty.
  - `for x in buffer` goes over the elements that were there when the loop began.
  - A function that makes a buffer and keeps it to itself can be pure, and an action may use such a buffer. Any other use
    of a buffer counts as an effect that cannot be undone, so rules, views, computed properties and actions cannot do it.
    Freeze the buffer and keep the list in a field instead.

## 4. Functions
- `Float area(Float radius) { ... }`. A function that returns nothing has the return type `void`.
- `func` in place of the return type asks the compiler to infer the result, the errors and purity.
  `pub` and recursive functions must state them.
- Function bodies use `return`. A single expression can be written `Int double(Int x) => x * 2`.
- `x => expr` and `(a, b) => { ... }` are closures. Their type is written `(Int, Int) => Int`. A function's name
  without parentheses is a function value. `sendable (Int) => Int` is a function that may go to a parallel task (section 8).
- Arguments are positional or labelled. After the first labelled argument, all must be labelled.
- `if` and `match` can be used as values; each branch's value is its last expression.
- `for item in items { ... }` and `while condition { ... }` are the loops.
- `match` must cover every case. Patterns are variants, literals, tuples, names, `Type name` and `_`, with optional
  `if` guards.

### Operator order
From tightest to loosest: calls, `.`, `[ ]` and `with`; `try` and unary `-`; `*` `/` `%`; `+` `-`; comparisons, which
cannot be chained; `not`; `and`; `or`; `??` and `catch`. So `try a() ?? b` means `(try a()) ?? b`.

### Purity
A pure function changes nothing outside itself and does no input or output, including reading the clock. It may read
entity state. `pub pure Decimal total(...)` promises purity to callers. Views and computed properties must be pure.
A trait's function counts as impure unless the trait marks it `pure`.

## 5. Errors
- `Config load(String path) fails IoError | JsonError`. Any `data` or `enum` value can be an error: `fail BadSize(3)`.
- A call that can fail must be marked with `try` or handled with `catch`.
  - `try f()` passes the error to the caller. Error types combine; no conversion is needed.
  - `try` covers a chain of calls, as in `try a().b()`, but not calls inside arguments or closures.
  - `f() catch fallback` supplies a value, or leaves with `return`, `fail`, `continue` or `break`.
  - `f() catch e { ... }` handles the error. The block leaves, or its last expression is the value.
- An error that leaves a UI event handler is shown in a dialog, using its `message` if it has one. Later, `on_error` can replace this.
  One that leaves the entry file is printed, and the process exits with code 1.
- A panic means a bug. It runs the crash handler and ends the process; it cannot be caught.
- `defer` runs at the end of the block. `use f = try fs.open(path)` closes `f` at the end of the block, also when an error or
  `return` leaves it early. It works for every type that has a `close` function without parameters that cannot fail.
- `fs.open(path)` opens a file to read, `fs.create(path)` an empty one to write, and `fs.append(path)` one to write at its
  end. A `File` has `read_line()`, which gives `none` at the end, `read_text()` for the rest, `read_bytes(most)`, `write(text)`
  and `write_bytes(data)`. These fail with `IoError`. Using a closed file, or writing to one that was opened to read, is a
  bug and stops the program. A file belongs to the task that opened it.

## 6. Entities
```
entity Invoice(Customer! customer) {
    Line[] lines
    Payment[] payments
    Decimal balance => total - paid
    rule "payments do not exceed the total": paid <= total
    action pay(Decimal amount, Date today) when amount > 0 { payments += [Payment(amount, on: today)] }
}
```
- The header lists what must be supplied to create one. If forgetting a value would be a bug, put it there.
  Implied defaults do not apply in headers. The body holds everything else.
- Only an entity's own code can assign its fields. This includes `bind:` in its own views.
- An entity cannot be put in a string as a whole; write its fields.
- Every entity has an `id`. Its type is specific to the entity, such as `Id<Invoice>`, so different kinds cannot be mixed.
- `expose person.name, person.email` makes parts of a related entity readable as if they were its own:
  `employee.name`. Exposed parts are read-only, and the link must be a required one.
- An entity with nothing beyond its header needs no body: `entity Person(String name)`.
- `many Invoice invoices by customer` is a computed list: every invoice whose `customer` is this entity. It needs a
  table of `Invoice`.

### Actions and rules
- An `action` changes entities as one step: it either completes or changes nothing. Actions called inside it are part
  of the same step. Its result type is inferred.
- `when` states when an action is allowed. It must be pure and may use the parameters. Calling the action at any
  other time fails with `NotAllowed`.
- `rule "text": condition` must hold after every outermost action. Otherwise the action fails with `RuleBroken`,
  which carries the text, and all its changes are undone.
- Actions cannot do input or output, read the clock, or suspend, because those cannot be undone. Pass such values in.
  Nor can they take or call functions held in variables, which might do any of these.
- An action cannot call itself.
- Every action can fail, so calls need `try` or `catch`.
- If an entity type has rules or a table, it can be created, and its fields assigned, only in actions. Closures inside an
  action do not count, because they could run later. The same goes for changing a table.

### Stores
- `table Customer customers` holds every `Customer` in the store. `add` returns the entity; `remove` deletes it.
  Tables change only in the store's actions. An entity type has at most one table, and a new entity of that type must
  be added before the action ends.
- A table can be read like a list.
- A store can also have fields, rules and actions, like an entity.
- `try Books.open("books.db")` opens or creates a saved store. `Books.in_memory()` is for tests.
- Entities of one store cannot link to those of another; an action that tries fails with `NotAllowed`. Each `id` is
  unique within its store and is never used again.
- Removing an entity affects links to it as follows:
  - a required link from a stored entity blocks removal with `StillReferenced`;
  - an optional link becomes `none`;
  - a list or set of entities drops it.
- A link from an entity that is in no table, such as a window's, never blocks removal.
- A removed entity that is still held elsewhere can be read, but its actions fail with `NotAllowed`. So does an action
  that would leave a stored entity linked to a removed one. A removed entity cannot be added again.

### Checking rules
- After an action, only the rules it may have affected are checked. The compiler lists the fields each rule reads, and
  only an entity's own code can assign them.
- A rule may read other entities through links only if its own entity type has a table. The store's index of links then
  finds the entities to recheck.
- A rule that scans a table runs in full when a field it reads changes. The compiler points out the cost.
- Test builds also run every rule and report any that this analysis missed.

### Saving
- Each outermost action is saved in the background, in order. The file is a SQLite database, with one table per entity
  type and a column per field. Numbers, text, dates and links are stored plainly, and other values as JSON.
- While a program has a store open, nothing else can open it.
- `open` checks every link and rule before the program sees the store. If one is broken, it fails with `IoError` and the
  file stays as it is. It never touches a file that is not a store.
- A store that is opened cannot hold functions, values of a trait type, or entities that are in none of its tables. The
  compiler reports these.
- A normal exit or a panic first writes everything still queued. A power cut or a forced kill can lose the most recent
  actions, but never part of an action or one from the middle. Provisional goal: at most one second of actions.
- `try books.saved()` waits until every action so far is on disk. It suspends, so it cannot be used inside an action.
- A failed save is retried, and later saves wait behind it. An open window shows the problem; later, `on_error` can
  replace that. If the program ends before saving works, it reports what was lost.

### Size
- A store is held in memory. Provisional limit: 1 million entities or 500 MB.
- At the limit, actions that make the store larger fail with `StoreFull`. Reading and removing still work.
- `Blob` holds a large file that stays on disk. Reading one suspends and can fail.

### Upgrading
- A store has a version, which is 1 if none is written. `invar release app.invar` records the shape of its saved data and
  its rules in `app.versions`, which is committed with the source. Run it for every version that reaches users.
- A released version never changes: the next change to the model needs `version N + 1`. Until that is released, it can
  change freely. The compiler compares each version with the one before:

| Change | Result |
|---|---|
| New table, new enum variant, or new field with a default or an optional type | Automatic |
| Field or variant removed or renamed, type changed, required field added | Compile error until an upgrade step covers it |
| Rule added or changed | Compile error until there is a step, which may be empty: saved data may break the rule. A change in a function that a rule calls is not noticed |

```
store Books version 3 {
    upgrade 2 { rename Customer.mail to email }
    upgrade 3 {
        drop Customer.fax
        Invoice.due = old => old.issued_on.plus_days(30)
    }
}
```
- `upgrade 3` turns version 2 into version 3. `old` has the recorded shape of version 2, so old types need not stay in
  the source. It has only what was saved: no computed properties and no `many`.
- `rename` and `drop` use the old names, and also work for types. `X.y = ...` uses the new names, and takes a value or a
  function of `old`, which must be pure.
- `Status = old => ...` replaces every value of a `data`, enum or distinct type. `Status.Paused = old => .Open` replaces
  one variant. Both reach values inside lists, maps and other values.
- In a step, a type name means the type as it was in the version that the step makes. A type that has not changed since
  is the one in the source, with its functions. If it changes later, a step that uses those functions stops compiling.
- If a field with a default was added in one version and removed in a later one, the step that added it must give older
  files a value, because its default is no longer known.
- A step cannot create entities, and a store cannot be renamed.
- `open` runs the steps in memory, checks every rule and then replaces everything in the file at once. If anything
  fails, the file is unchanged and the error names the entity and the rule.
- A program cannot open a file saved by a newer version of the store. If a file was saved while a version was still being
  written, `open` makes the automatic changes and refuses it if it needs any other.

## 7. Generics and traits
- `T? largest<T: Ord>(T[] items)`.
- A type lists its traits: `data Book(String title): Describe { ... }`. `extend Type: Trait { ... }` adds one to a type
  you cannot edit; you must own the type or the trait.
- A trait can be used as a type, as in `Describe[]`; calls are then dispatched at run time.
- `data` and enums get equality, hashing and debug output when all their parts support them.
- Generic code is compiled once per memory layout. All references share one copy; `Int`, `Float` and `Decimal` have their
  own. Large `data` values may be stored as references, which a program cannot observe because they are immutable.
  Release builds may specialize further.

## 8. Concurrency
- Blocking calls suspend a lightweight task, not an OS thread. There is no `async`.
- Every task belongs to a `scope`. A scope waits for its tasks; leaving early cancels them. If a task fails, the
  others are cancelled and the error leaves the scope.
- A **domain** is a group of tasks that run one at a time. Each entity belongs to the domain that created it.
  - `s.start(f)` runs in the same domain, so it may use the domain's entities. Tasks of a domain switch only where one
    of them waits, so code that does not wait is never interrupted. The new task gets its first turn when this one waits.
  - `s.spawn(f)` runs in parallel in a new domain. Its captures and result must be **sendable**.
- Sendable: numbers, strings, `data`, enums and collections whose parts are all sendable, closures whose captures are,
  and channel ends, `Mutex` and `Atomic`. Entities, stores and buffers are not.
- A function type does not show what a closure captured, so parameters, fields, results and channels that carry functions
  to other tasks mark the type: `sendable (T) => U work`. The compiler checks the captures where the closure is given.
  A local that starts as a closure or a function's name needs no mark. A `sendable` function fits where an unmarked one
  is expected.
- A type parameter whose values go to other tasks is marked `T: Sendable`.
- `s.spawn` may capture a local only if it is never reassigned. It does not need `!`.
- A function can start tasks in its caller's scope: `void load_all(Scope s, String[] paths)`, called as `load_all(s, paths)`.
  These tasks can go on after the function returns. They must handle their own errors, because an error would leave the
  scope in the caller. Only a parameter can be a `Scope`, and a scope cannot go to a parallel task.
- `task.join()` waits for a task and gives its result. It fails with the task's own errors, so it needs `try` or `catch`.
  In a scope, a failed task also cancels the code that waits for it, so to go on after an error, handle it inside the
  task. A task from `ui.start` cancels nobody when it fails, so there `catch` is enough. Joining a cancelled task is a bug
  and stops the program.
- `task.cancel()` stops a task at its next loop, call or wait, and it receives nothing more. Its `defer` blocks
  still run to their end, and an action is never cut off halfway.
- `var! (sender, receiver) = channel<Int>(capacity: 16)` makes a channel. `sender.send(x)` waits while it is full.
  `receiver.receive()` waits for a value and gives `none` once the channel is closed and empty; `for x in receiver` does
  that until the end. A channel closes with `sender.close()`, or when its last sender is gone. Sending to a closed
  channel is a bug; what is sent when no receiver is left is dropped.
- If every task waits for another one, the program stops with an error instead of hanging.
- A constant that holds an entity cannot be used in a parallel task.
- `var! total = Mutex(0)` makes a value that tasks share. `T` in `Mutex<T>` must be sendable.
  - `total.update(n => n + 1)` replaces the value. Others who want to change it wait until that is done. If the function
    fails, the value stays as it was. `update_with` takes a function that gives the new value and a result, and returns
    the result. `total.set(5)` waits for its turn too.
  - `total.get()` gives the latest finished value and never waits. Computing a new value from it and then calling `set`
    can lose a change of another task; use `update`.
  - Changing a `Mutex` inside its own `update` would wait forever, so the program stops with an error.
  - A `Mutex` whose value leads back to itself is not freed while the program runs.
- `Atomic(0)` is a shared `Int`, for counters. `add(n)` changes it, `next()` adds 1 and gives the new number, and
  `replace(old, new)` sets it only if it still holds `old`. It also has `get` and `set`.
- Each parallel task has its own copy of a constant, so one that holds a `Mutex`, `Atomic` or `Buffer` cannot be used
  there. Pass a `Mutex` or `Atomic` to the task instead.
- An entity's counter is used by one domain only, so it needs no locking. Objects shared between domains count atomically.
- Each domain collects its own circles, without stopping the others.
- To send a buffer to another domain, `freeze` it and send the list. Changing the data there takes a copy.
- Whether a function can suspend is inferred. For a `pub` function it is part of the module's recorded interface.

This rules out data races. It does not rule out waiting in a circle or logic races: within a domain, entity state can change
across any call that suspends.
The compiler warns when a field is assigned a value computed from what it held before such a call.

## 9. Desktop UI
- `view` declares a pure function whose body lists widgets. It has no variables. An entity's unnamed `view { ... }` is what
  `ui.run(title, entity)` displays. A named one, `view row(Todo todo) { ... }`, is reusable.
- Only views can contain widget blocks such as `Column { ... }`. `if`, `for`, `match` and constants work inside them.
- `Row`, `Column` and `Scroll` hold widgets, `width` and `height` fix a size, and `grow` takes the leftover space.
  A `Column` has its widgets below each other, and `Spacer()` pushes the ones after it to the far side. `Text`, `Heading`,
  `Button`, `ListItem` and the input widgets below are the others. Every widget accepts `width`, `height`, `grow` and `key`.
- `bind: place` connects a widget to a variable field, or part of one, in both directions. If a bound list element
  has been replaced since the view ran, the write is dropped and the view runs again.
- Input widgets are typed: `TextField` binds a `String`, `NumberField` a number, `DateField` a
  `Date` and `Checkbox` a `Bool`. Text that is not valid is marked in the field and not written.
  `TextArea` binds a `String` with several lines. An empty number is zero, and a zero in a field with a `hint` shows the hint.
- `for var` gives names that `bind:` can use. Other code cannot assign them, because it may run after the list has changed.
- `Button("Issue", action: books.issue(invoice, ui.today))` describes an action call without running it. The button is
  disabled while the action's `when` is false.
- `ui.today` is the current date as UI state; views re-run when it changes. Only a view may read it and still be pure.
- `ui.run` returns when the window closes. One window can be open at a time. `ui.ask_save_path(name)` and
  `ui.ask_open_path()` show the system's dialogs and give `none` if the user cancels. All of these fail with `UiError`.
- The UI is one domain. Handlers are tasks in it, so waiting on a file does not freeze the window. Heavy computation
  does, and belongs in `spawn`. A user can click again while the handler of the first click still waits.
- `ui.start(f)` starts a UI task that is cancelled when the window closes. It works only while a window is open. An error
  that leaves the task is shown in the window, like one from a handler.
- `ui.run` returns once the handlers that still run are done, so closing the window does not cut off a save. If one of
  them fails after that, `ui.run` fails with `UiError`.
- Only the main program and its domain can open windows and dialogs; in a parallel task they fail with `UiError`.
- After a handler finishes or suspends, the view re-runs and the difference is applied. Widgets in a `for` are matched
  by position unless they have a `key:`.
- The toolkit draws its own widgets. Keyboard use, input methods and screen readers are required for 1.0.
- Freeing memory must not hold up a window: the circle collector works in small steps, most of them while the program
  waits for its user, and frees a very large structure in parts. Provisional goal: pauses under 2 ms with a 500 MB heap.
  So far, objects that all refer to each other are checked in one go, which takes longer if there are tens of thousands.

## 10. Tests
- `test "name" { ... }` runs once. `test "name" for Int x, Int y { ... }` runs with many generated inputs and reports
  the smallest failing case it finds. Tests live beside the code they cover.
- `assert condition` checks a value. `assert call fails ErrorType` checks that a call fails.
- An error that leaves a test fails it.

## 11. C interop
```
type Tree = distinct Pointer

extern "C" from "cjson" {
    Tree? parse(String text) = "cJSON_Parse"
    Int32 size(Tree tree) = "cJSON_GetArraySize"
    void free(Tree tree) = "cJSON_Delete"
}

// How many items a JSON list has, or none if the text is not JSON.
pub Int32? count_items(String json) {
    Tree! tree = unsafe { parse(json) } ?? return none
    defer unsafe { free(tree) }
    return unsafe { size(tree) }
}
```
- `extern "C"` declares foreign functions. Calling one requires `unsafe`, and the guarantees above then depend on the
  declaration and the wrapper being correct. A wrong type in a declaration is not noticed.
- `= "cJSON_Parse"` gives the name in C, if it differs. Without `from`, a function is in C's standard library.
- `from "sqlite3"` finds `sqlite3.dll`, `libsqlite3.so` or `libsqlite3.dylib`: first next to the program, then where the
  system keeps its libraries, but never in the folder that the program happens to be started from. A name that already
  has such an ending is used as it is. `invar build` does not copy libraries.
- A library is loaded when one of its functions is first called, so one program can declare libraries of several systems.
  If the library or the function is missing, the program panics.

| Invar | C |
|---|---|
| `Int8` to `Int64`, `UInt8` to `UInt64` | The integer of that size. `int` is `Int32`, so `Int` is refused |
| `Float`, `Bool` | `double`, `bool` |
| `String` | `const char*` in UTF-8, or 16-bit units with `@utf16`. An argument is valid only during the call. A result is copied, and never freed |
| `Pointer` | Any address, such as a handle. Invar can only compare it and give it back |
| `String?`, `Pointer?` | The same, where NULL is `none`. A NULL without the `?` is a panic |
| A `distinct` type of one of these | The same. It keeps different handles apart |

- C often fills in values through addresses that it gets. A parameter marked `out` is left out of the call and becomes part
  of the result, after what the function returns:

```
extern "C" from "user32" {
    @utf16 Int32 window_text(Window window, out String text[size], Int32 size) = "GetWindowTextW"
    UInt32 thread_of(Window window, out UInt32 process) = "GetWindowThreadProcessId"
}

var! (length, title) = unsafe { window_text(window, 200) }
```
- If the function returns nothing and has one `out`, the result is that value alone. What C does not fill in is 0, or
  `none` for a `Pointer?`. All of it is available even if the function reports an error, so check that first.
- `out String text[size]` gives C room for text. `size` is another parameter, which says how many bytes fit, or how many
  16-bit units with `@utf16`. The text ends at the first zero. If C cut it off within a character, that part is left out.
- `@utf16` means that all text of the function is UTF-16, as in the Windows functions that end in `W`. Those that end in
  `A` read other letters than A to Z wrongly. Without it, text is UTF-8.
- On Windows, `GetLastError` can be declared like any function, and gives the error of the call before it.
- `data` inside an `extern` block is laid out as a C struct, with the fields in the order written. Elsewhere it is ordinary
  `data`. Only such `data` can go to C.

```
extern "C" from "user32" {
    data Rect(Int32 left, Int32 top, Int32 right, Int32 bottom)
    data MonitorInfo(UInt32 size, Rect all, Rect work, UInt32 flags)
    Int32 monitor_info(Pointer monitor, ref MonitorInfo info) = "GetMonitorInfoW"
    Int32 each_window((Window, Int64) => Int32 visit, Int64 extra) = "EnumWindows"
}

extern "C" from "shell32" {
    @utf16 data TrayIcon(UInt32 size, Window window, UInt32 id, UInt32 flags, UInt32 message, Pointer? icon, String tip[64])
    Int32 change_tray(UInt32 change, in TrayIcon icon) = "Shell_NotifyIconW"
}
```

| Written before a parameter | C gets | The result |
|---|---|---|
| Nothing | The value | |
| `in` | The address of a copy, which it only reads. `none` is NULL for `in Rect?` | |
| `ref` | The address of a copy, which it may change | Includes the new value. The caller's own value stays as it was |
| `out` | The address of an empty place | Includes what C put there |

- `String tip[64]` in such `data` holds the text itself. Text that does not fit, with a zero at the end, is a panic. A
  plain `String` is an address, and C may use it only during the call.
- A parameter with a function type takes a function that C calls back. C may call it only until the foreign function
  returns, unless the parameter is marked `keep`. Those, and functions in `data`, stay until the program ends.
- A panic in such a function waits: C gets 0 from this and later calls, and the program stops once C has returned. Errors
  must be caught inside. If C calls one from another thread, the program ends at once.
- To read what is at an address, declare C's `memcpy` with the type: `void read_rect(out Rect to, Pointer from, UInt64 size)
  = "memcpy"`.
- Foreign functions cannot be passed around as values. Undoing an action does not undo what foreign code did.
- If foreign code crashes, the program ends at once, which loses as much as a power cut.
- Foreign functions that may take long are marked `@blocking`. While one runs, the task that called it waits, and other
  tasks and windows go on. Without the mark, a call holds up all tasks that take turns with it.
  - C runs the function on any thread, so do not mark one that depends on its thread, such as one that handles the
    messages of a window. Several calls can run at the same time, if tasks make them; if the library does not allow that,
    use a `Mutex`.
  - Functions that C calls back run in the task that made the call, and may wait.
  - Cancelling does not end C code: the task stops once C has returned.
- Not possible yet: C's `float` and `long`, arrays, unions, structs without the usual gaps between fields, and functions
  with `...`.

A package that contains `unsafe` or `extern` must declare it in its manifest; otherwise it does not compile. The app
approves each such package by name, including indirect dependencies. An update that starts using `unsafe` stops the build
until it is approved. This covers memory safety only: a package without `unsafe` can still delete files.
A single file outside a package needs no declaration.

## 12. Shipping
- `invar build app.invar` checks the program and makes one executable, `app` or `app.exe`, for the system it runs on.
  `-o` chooses another name. It replaces only a file that it made before.
- The executable needs neither Invar nor the source files. It contains the interpreter and the source, so anyone who
  has it can read the source. Compiling to machine code comes later.
- It also contains `app.versions`, so it upgrades the files of its users.
- All its arguments belong to the program. If the program fails, it names the file and line, but not the folders of
  whoever built it.
- On Windows, a program with a window opens no console, and shows a failure in a dialog. The executable is not signed:
  sign it after building.
- macOS is not supported yet, because every change to an executable there needs a new signature.
- On Linux it needs a system with the same or newer basic libraries, so build on the oldest one you support.

## 13. Decided against
- **Inheritance:** real things have several roles at once; relationships model that better.
- **Declaring by assignment (`x = 5`):** it could not be told apart from changing `x`.
- **Pipelines, list comprehensions, separate mutable collections:** existing features already cover them.
- **Checked moves between domains:** they would bring in ownership rules. `freeze` covers the common case.
- **`weak` references:** a weak link can become empty at any time, so a required link could not be one, and forgetting to
  write `weak` would leak memory. The circle collector needs nothing from the programmer.
- **A full garbage collector:** it would have to run alongside the program to avoid pauses, and usually uses more memory.
- **Loading entities on demand:** it would hide disk reads inside pure functions and views.
- **Deferred:** units of measure, compile-time evaluation, query syntax.

## 14. Open questions
1. Windows Smart App Control blocks unsigned programs. How does Invar help developers sign the apps they ship?
2. What does a package manifest look like? The `unsafe` declaration in section 11 depends on it.
