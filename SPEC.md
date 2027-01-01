# Invar: draft specification 0.3

Invar is short for "invariant": a condition that always holds. Source files end in `.invar`.
The name is a working name until a trademark check is done. So far a parser, most of the type checker and an interpreter exist.

**Purpose:** describe your business, and get a safe app for desktop, web, cloud and mobile.
**Promise:** if it compiles, it has no null crashes and no data races, and you can learn it in a weekend.
**Targets:** desktop apps on Windows, macOS and Linux, web apps, cloud services, and mobile apps on Android and iOS.
**Direction:** programs are compiled. So far only simple ones can be (section 12); an interpreter runs the others.
**Built so far:** desktop only, shipped as one native executable. Section 15 has the open questions about the others.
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
  - `"""` starts text of several lines, and the first line follows on the next line. The indentation of the closing `"""`,
    which has a line of its own, is taken off every line. A line with less is an error, unless it is empty. The text ends
    before the last line break. `{name}` and escapes work as usual. Line breaks are always `\n`, also in files from
    Windows.
  - `r"C:\new\{temp}"` is raw text: no escapes and no interpolation. `r"""` does the same for several lines.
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
  treated as a `T`. An entity's variable fields are not, because another task may change them; name the value with
  `if var!` instead.
- `if var! member = book.borrower { ... }` runs the block if the value is not `none`. The constant exists only inside the
  block, not in the `else`. `while var! line = try file.read_line() { ... }` reads the value again each time.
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
  - `count` says how many match. `flat_map` joins the lists that a function gives. `a.zip(b)` pairs up two lists and is as
    long as the shorter one.
  - `min_by` and `max_by` give the first element with the smallest or largest key, or `none` for an empty list.
  - `items.fold(0, (sum, x) => sum + x)` combines all elements, from the first to the last.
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
  without parentheses is a function value. A closure may state the types of its parameters, all or none:
  `var! double = (Int x) => x * 2`. This is needed only where the context does not give them.
- `sendable (Int) => Int` is a function that may go to a parallel task (section 8).
- Arguments are positional or labelled. After the first labelled argument, all must be labelled.
- `if` and `match` can be used as values; each branch's value is its last expression.
- `for item in items { ... }` and `while condition { ... }` are the loops.
- `match` must cover every case. Patterns are variants, literals, ranges, tuples, `data`, lists, names, `Type name` and
  `_`, with optional `if` guards.
  - `Point(x, _)` opens a `data` value. It lists every field, in order.
  - `[]`, `[a, b]` and `[first, ..]` open a list. `..rest` names the remaining elements. A pattern has at most one `..`.
    Covering every case includes every length.
  - `50..=100 => "pass"` matches numbers of any type, `Decimal` and `Float` too. A range that can never match is an error.

### Ranges
- `0..<10` leaves out the end and `1..=12` includes it. `..` alone between numbers is an error that names both.
- `for i in 0..<10` goes over the numbers, which are `Int`. If the start is past the end, there are none.
- `(0..<100).step(10)` skips and `(1..=10).reverse()` counts down. A step below 1 panics.
- `items[1..<4]` is part of a list. `items[1..]` runs to the end and `items[..<3]` starts at the beginning. It panics if a
  bound lies outside the list. Text has no such form, because finding the nth character means counting from the start.
- A constant can hold a range, but its type has no name, so a field or parameter cannot.

### Operator order
From tightest to loosest: calls, `.`, `[ ]` and `with`; `try` and unary `-`; `*` `/` `%`; `+` `-`; ranges;
comparisons, which cannot be chained; `not`; `and`; `or`; `??` and `catch`. So `try a() ?? b` means `(try a()) ?? b`.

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
- A type parameter after `fails` stands for the errors of a function that is passed in: none, one or several. If there are
  none, the call needs no `try`. The library's own functions that take a closure work the same way.
  ```
  U[] each<T, U, E>(T[] items, (T) => U fails E work) fails E {
      U[] out = []
      for item in items { out += [try work(item)] }
      return out
  }
  ```
  If several functions are passed in, `E` stands for the errors of all. `each<Int, String>(...)` states the other types and
  leaves `E` to be worked out.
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
- Tab and Shift+Tab go through the widgets in the order of the view, and go on from the last one used even if it is gone.
  The list items directly in one `Row`, `Column` or `Scroll` are a single stop: arrow keys, Home, End, Page Up and
  Page Down move among them, and Enter or Space uses one. Elsewhere those keys scroll, except where a field needs them.
- `on_enter: f` on a field with one line runs `f` when Enter is pressed, unless its text is not valid. The focus stays.
- `Button("Save", save, shortcut: "Ctrl+S")` can be used from anywhere in its window. A shortcut is written out, so that
  the compiler can check it: `Ctrl`, `Shift` and `Alt` with a capital letter, a digit, `F1` to `F12`, `Enter`, `Delete` or
  `Escape`. All but function keys and `Escape` need `Ctrl`, which is the command key on a Mac. Keys for editing text and
  quitting are refused. If two enabled buttons share a shortcut, the first one is used.
- Input methods, as for Chinese, Japanese and Korean, work in all fields. A bound variable gets the text once it is
  put together, or when the user goes elsewhere. Until then, Tab, Enter and shortcuts do nothing in the window. Number
  and date fields also take wide digits, such as `１２`.
- Fields cut, copy and paste with the clipboard of the system. A line break pasted into a field with one line becomes a space.
- The toolkit draws its own widgets and brings a font for Latin and Cyrillic letters. For other characters it uses the
  fonts of the system. Screen readers are also required for 1.0.
- Freeing memory must not hold up a window: the circle collector works in small steps, most of them while the program
  waits for its user, and frees a very large structure in parts. Provisional goal: pauses under 2 ms with a 500 MB heap.
  A very large map or set is still dropped in one go.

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
  has it can read the source.
- It also contains `app.versions`, so it upgrades the files of its users.
- All its arguments belong to the program. If the program fails, it names the file and line, but not the folders of
  whoever built it.
- On Windows, a program with a window opens no console, and shows a failure in a dialog. The executable is not signed:
  sign it after building.
- `invar build --native app.invar` makes machine code instead, with LLVM. It works on Linux and needs `clang` and `gzip`. The executable
  has no interpreter, and of the source only the lines that its messages show.
  - So far it covers all kinds of values except `Buffer` and `File`, entities, actions, rules, stores, windows, functions,
    generic functions, closures, traits, errors, conditions, loops, `defer`, `use`, scopes, tasks, channels, `Mutex`, `Atomic`,
    `print`, `json`, `hash`, `env.args`, `fs.walk`, and reading and writing whole files with `fs`.
  - Files of stores are the same as those of the interpreter.
  - Still missing are upgrade steps of stores, `Buffer`, files that stay open, `assert` and C functions.
  - In a program with tasks or windows, each loop and call looks whether its task was cancelled, which costs some speed.
  - Its circle collector does not work in small steps yet. It looks at everything in one go, each time the number of entities
    and of variables shared with closures has doubled.
- macOS is not supported yet, because every change to an executable there needs a new signature.
- On Linux it needs a system with the same or newer basic libraries, so build on the oldest one you support.

## 13. Decided against
- **Inheritance:** real things have several roles at once; relationships model that better.
- **Declaring by assignment (`x = 5`):** it could not be told apart from changing `x`.
- **List comprehensions, separate mutable collections:** existing features already cover them.
- **The operator `|>`:** methods chain already, and `f.then(g)` joins functions. `pipeline()` (section 14) is something else:
  it runs the steps at the same time.
- **Higher-kinded types and monads:** `try` covers their main use, and they make error messages hard to read.
- **Specialization, variadic templates and numbers as type parameters:** they add much to the language for little use in apps.
- **`identity`, `curry` and `flip`:** a closure is clearer. **`fold_right`:** use `reverse().fold(...)`.
- **Checked moves between domains:** they would bring in ownership rules. `freeze` covers the common case.
- **`weak` references:** a weak link can become empty at any time, so a required link could not be one, and forgetting to
  write `weak` would leak memory. The circle collector needs nothing from the programmer.
- **A full garbage collector:** it would have to run alongside the program to avoid pauses, and usually uses more memory.
- **Loading entities on demand:** it would hide disk reads inside pure functions and views.
- **Query syntax:** list methods such as `filter` and `sort_by` already do this.
- **Macros:** code that writes code is hard to read, and hard for editors and error messages to explain.
- **`yield`:** a function that pauses halfway raises questions about open files, `defer` and entities that change in the
  meantime. `Iterate` (section 14) covers the need.
- **Type aliases:** a second name for `Int` looks like protection and gives none. Use `distinct` or `data`.
- **New operator symbols:** they are hard to read and to search for.
- **Short lambdas such as `.title` or `it`:** `b => b.title` is short enough, and a leading dot already means a variant.
- **Capture lists:** closures see the variables themselves, and those sent to parallel tasks are checked already.
- **Functions inside functions:** a closure does the same, and a private function beside it can be tested.
- **Overloading:** default arguments, generics and traits cover it, and one name means one function.
- **Subscribing to events:** it hides what a change sets off, and forgotten listeners keep objects in memory. `after` names
  it in one place.
- **`select` over channels:** send every kind of message through one channel, as an enum, and use `match`.
- **Names for tuple parts:** a `data` of one line does the same.
- **Replacing functions in tests:** the test would no longer check the real program.
- **Loop labels:** put the loops in a function and `return`.
- **Arenas, ownership and borrowing:** memory stays automatic. `Buffer` covers code that must be fast.

## 14. Decided, not built yet
Nothing in this section works yet. Each part moves to its own section above once it is built.

### Generic types
```
data Page<T>(T[] items, Int total)

enum Tree<T: Ord> {
    Leaf
    Node(Tree<T> left, T value, Tree<T> right)
}

entity Selection<T>(T[] items) {
    Int index
    T? current => items.get(index)
    action next() when index + 1 < items.length { index += 1 }
}
```
- `data`, enums, entities and traits can have type parameters. Stores cannot.
- The types are inferred from the arguments or from what the context expects: `Page<Book> page = Page(books, total: 90)`.
- A `Page<Book>` is not accepted as a `Page<Describe>`, just as a `Book[]` is not accepted as a `Describe[]`.
- A generic `data` or enum is sendable, comparable or usable as a key when its parts are.
- A table names the types: `table Selection<Book> picks`. `Selection<Book>` and `Selection<Member>` count as different
  entity types, each with its own table, its own `Id` and its own table in the file.
- Links follow the usual rules once the types are filled in. A field of type `T` is a required link if `T` is an entity.
- A change to a generic entity changes every table of it, and an upgrade step covers each one by its full name:
  `Selection<Book>.index = ...`.

### Traits
- A trait's function can have a body, which types get unless they write their own. If two traits of a type give the same
  function a body, the type must write its own.

```
trait Named {
    String name()
    String greeting() => "Hello {name()}"
}
```
- `: Ord` gives `data` or an enum an order. Fields compare in the order written, and variants too. All parts must have an
  order. A type can instead write `Order compare(Task other)`, which gives `.Less`, `.Equal` or `.Greater`.
- `==` always compares the whole content, so two values can be `.Equal` in order and still differ. Sorting leaves such
  values in the order they had.
- `Add`, `Subtract` and `Multiply` make `+`, `-` and `*` work on `data`, enums and distinct types. Their functions are
  `add`, `subtract` and `multiply`, which must be pure. There are no other operators to define.
- `+` and `-` take the same type on both sides. `: Multiply<Float>` with `Vec multiply(Float by)` allows `vec * 3`, but not
  `3 * vec`. Plain `: Multiply` takes the same type.

```
data Vec(Float x, Float y): Add {
    Vec add(Vec other) => Vec(x + other.x, y + other.y)
}
```
- `Iterate<T>` has one function, `T? next()`, which gives `none` at the end. A type that has it can be used in `for`.
- A type's own `next` may declare `fails`. The loop is then written `for line in try lines`, and `try` covers both getting
  `lines` and each step. Such a type cannot be used where an `Iterate<T>` is expected, because that would hide the errors.

- Tuples have an order if their parts do. The first parts compare first, so `sort_by(p => (p.last, p.first))` works.
- `Order` has `then(other)`, which decides when the first is `.Equal`, and `reverse()`.
- `: Combine` with `Money combine(Money other)` says how two values of a type become one. It must be pure, and the grouping
  must not matter: `a.combine(b).combine(c)` equals `a.combine(b.combine(c))`. The compiler cannot check that, but a test
  with generated inputs can. `items.combine_all()` gives `none` for an empty list.

### Generic functions
```
extend<T: Ord + Hash> T[] {
    Bool is_rising() => is_sorted() and unique().length == length
}

T twice<T: Number>(T x) => x + x
```
- A function that takes a closure is pure in a call if everything else in it is pure and the closure is too. A parameter of
  type `pure (T) => U` accepts only pure functions. `pure sendable (T) => U` asks for both.
- `extend<T>` adds members to a generic type, here to every list whose elements have an order and can be keys. The rules of `extend` apply.
- `T: Number` stands for any built-in number type. It allows `+`, `-`, `*`, comparisons and number literals. There is no `/`,
  because `Decimal` has none.

### Text
- `to_text` works on all numbers and dates: `x.to_text(decimals: 2)`, `n.to_text(width: 8)`,
  `due.to_text("d MMMM yyyy")`. There are no format codes inside `{ }`.
- `to_text` writes English names and a decimal point on every computer. `due.to_text("d MMMM yyyy", locale: Locale.user())`
  follows the user's language.

### Parallel work on lists
```
FileHash[] hashes = try paths.parallel_map(path => try hash_file(path))

parallel for path in paths { try compress(path) }
```
- `parallel_map` gives the results in the order of the list. `parallel for` is for work without results.
- Both run one item per processor core at a time. `paths.parallel_map(f, at_once: 4)` and
  `parallel(at_once: 4) for path in paths` choose another number.
- The function and the body follow the rules of `s.spawn`: what they capture must be sendable and never reassigned. So the body
  cannot assign outer variables; a total goes through an `Atomic` or `Mutex`.
- The first error cancels the other items and leaves the call or loop. What finished items did is not undone.
- `continue` works in the body. `break` and `return` do not, because other items are already running.
- `parallel_filter` and `parallel_sort_by` give the same result as `filter` and `sort_by`.
- `parallel_fold(start, step, combine)` folds parts of the list at the same time, each from `start`, and joins the results with
  `combine`. The result is the same each time only if the grouping does not matter to `combine` and `start` adds nothing,
  such as 0 for a sum.

### Pipelines
```
Saved[] saved = try photos.pipeline()
    .stage(path => try load(path))
    .stage(image => resize(image), at_once: 4)
    .stage(image => try save(image))
    .run()
```
- Each item goes through the stages in order, and all stages work at the same time: while the first item is in the second
  stage, the second item is in the first.
- A stage works on one item at a time, or on as many as `at_once` says. Results keep the order of the source.
  `.run(ordered: false)` gives them as they finish.
- A stage that is ahead waits for the next one, so memory stays limited. One item may wait between two stages, or more with
  `.stage(f, waiting: 10)`.
- The source is a list, a `Receiver` or an `Iterate`. What goes from stage to stage must be sendable, and stages follow the
  rules of `s.spawn`.

| Step | Meaning |
|---|---|
| `.stage(f)` | Gives each item to `f`. If `f` gives `none`, the item is left out |
| `.stage_many(f)` | `f` gives a list, and each element goes on by itself |
| `.stage_with(start, f)` | `f` takes what it remembers and an item, and gives both anew as a pair. It has no `at_once` |
| `.batch(100)` | Goes on with lists of 100 items. The last may be shorter |

| End | Meaning |
|---|---|
| `.run()` | Gives a list of the results |
| `.each(f)` | Calls `f` with each result in the caller's domain, so it can call actions, for example to show progress |
| `for x in pipeline` | The same as a loop. Leaving the loop cancels the rest |

- Nothing runs before the end is called. The end fails with the errors of all stages, so `try` covers the chain, and a loop
  is written `for x in try pipeline`.
- The first error cancels the other items. What finished stages did is not undone. To go on after an error, a stage
  handles it, or gives a `Result`.
- A pipeline helps when stages have different limits, such as one disk and four cores. If every stage can run freely,
  `parallel_map(x => b(a(x)))` is simpler.

### Different work at the same time
```
var! (user, orders) = parallel (try load_user(id), try load_orders(id))
Page page = try race([() => try load(near), () => try load(far)])
```
- `parallel (a, b)` runs each expression as a parallel task and gives a tuple. The first error cancels the others.
- `race(works)` gives the result or error of the first one to finish and cancels the others. `first_success(works)` passes over
  errors, and fails with the last one if all fail. Both panic if the list is empty.
- `retry(times: 3, wait: Duration.seconds(1), work)` tries again after an error. The last error leaves the call.
- `every(Duration.minutes(5), work)` repeats until its task is cancelled or `work` fails. Runs never overlap.
- `var! limit = Limit(4)` lets at most four tasks at a time into `limit.run(work)`; others wait. A `Limit` is sendable.
- `s.spawn(work, priority: .Low)` runs only while no task of normal priority is waiting for a processor core.

### More channels
- `var! news = broadcast<Int>(capacity: 16)` makes a channel where each receiver gets every value sent after it joined.
  `news.receiver()` joins and `news.send(x)` sends. The sender waits for the slowest receiver.
- `receiver.debounce(Duration.millis(300))` gives a receiver of only those values that are followed by a pause of that length.
  `receiver.throttle(d)` lets at most one value through in that time and drops the others.

### Actors
```
scope s {
    var! shop = s.actor(() => Stock())
    shop.tell(stock => stock.add(5))
    Int left = shop.ask(stock => stock.count)
}
```
- `s.actor(make)` runs `make` in a new domain, which owns the entity that it gives. The result is an `Actor<Stock>`, which is
  sendable. The entity itself never leaves its domain.
- `ask(f)` runs `f` there and waits for its result. It fails with the errors of `f`. `tell(f)` does not wait for `f`, which must
  handle its own errors. It waits only if 1,000 calls are waiting already; `s.actor(make, waiting: 50)` changes that.
- `f` must be `sendable`, and so must its result. Calls run one at a time in the order they arrive, and each one ends before
  the next begins, even if it waits for something. So no locks are needed.
- An actor that asks itself, also through others, would wait forever, so the program stops with an error.
- The actor ends when nothing refers to it any more and its calls are done.

### Shared maps
- `SharedMap<K, V>()` is a map that tasks change together. `get`, `set`, `remove` and `update(key, change)` each happen as a whole,
  and tasks that use different keys rarely wait for each other. `to_map()` gives a `Map` of one moment.

### How tasks run
- Parallel tasks share a pool with one thread per processor core, so a program can have many thousands of them. `@blocking`
  functions and file access use other threads.
- Sendable values are shared between domains and not copied. Their counters are atomic, as section 8 says.

### Time limits
- `within(Duration.seconds(5), () => try load(url))` gives the result of the function, or cancels it and fails with `TimedOut`.
  The function runs in the same domain, so it may use entities.
- It stops like a cancelled task: at its next loop, call or wait, after its `defer` blocks, and never within an action.
  C code that is running finishes first.

### Regular expressions
```
const Regex PHONE = Regex(r"\d{3}-\d{4}")
```
- `matches` tests the whole text. `find`, `find_all` and `replace` look anywhere in it.
- A pattern of only constants is checked while compiling. Otherwise `Regex(text)` can fail with `RegexError`.
- Searching takes time in proportion to the length of the text, whatever the pattern. So there are no back-references.

### Dates and times
| Type | Meaning | Example |
|---|---|---|
| `Time` | Time of day | `Time(9, 30)` |
| `DateTime` | Date and time on a clock, in no particular zone | `DateTime(Date(2027, 1, 15), opens)` |
| `Instant` | A moment, the same everywhere | `Instant.now()` |
| `Duration` | A length of time | `Duration.minutes(5)`, `Duration.millis(300)` |

- `Instant - Instant` gives a `Duration`, which can be added to an `Instant` or another `Duration`.
- `saved.at(Zone.local())` gives the `DateTime` of a moment, and `meeting.instant(zone)` the moment of a `DateTime`. The zone is
  always written. `Zone.named("Asia/Tokyo")` can fail.
- The list of zones comes from the system, which updates keep current. If it has none, the copy in the program is used. So
  two computers can disagree for a while about a rule that has just changed.
- When clocks change, a time that occurs twice means the first one, and a time that is skipped moves on by the gap.
- `wait(Duration.seconds(5))` suspends the task, so an action cannot use it. A timer is a loop that waits.
- `Instant.now()`, `Zone.local()` and `Locale.user()` read the computer's settings, so they are not pure.

### Lists
| Group | New functions |
|---|---|
| Change | `filter_map` `flatten` `unzip` `insert_at` |
| Select | `take_while` `drop_while` `unique` `unique_by` |
| Search | `find_last` `index_of` `find_index` |
| Reduce | `reduce` `running_fold` `sum_by` `combine_all` |
| Order | `sort` `sort_with` `min` `max` `is_sorted` |
| Group | `count_by` `index_by` `to_map` |
| Split | `chunks` `windows` `chunk_by` |

```
T? reduce((T, T) => T combine)                 // none if the list is empty
U[] running_fold<U>(U start, (U, T) => U step) // the result after each element
U[] filter_map<U>((T) => U? change)            // leaves out each none
T[] sort_with((T, T) => Order compare)
Map<U, Int> count_by<U: Hash>((T) => U key)
Map<U, T> index_by<U: Hash>((T) => U key)      // the last one with a key stays
T[][] chunks(Int size)                         // the last may be shorter
T[][] windows(Int size)                        // each run of `size` neighbours
T[][] chunk_by<U: Eq>((T) => U key)            // splits where the key changes
```
- `min` and `max` give `none` for an empty list. `unique` keeps the first of equal
  elements. A size below 1 panics.
- `sort_by(key, descending: true)` sorts the other way.
- `to_map` works on a list of pairs. The last pair with a key stays.

### Other values
- Maps get `map_values`, `filter`, `merge(other, combine)` and `update(key, change)`. The last gives `change` the old value or `none`.
- Sets get `map`, `filter`, `any` and `all`.
- Optionals get `map` and `filter`. The function given to `map` may itself give an optional: `text.map(t => parse(t))`.
- Buffers get `sort_by`, `reverse` and `fill`, which change the buffer.
- `min(a, b)`, `max(a, b)`, `clamp(x, low, high)` and `compare(a, b)` work on all types with an order; `abs(x)` and `sign(x)` on numbers.
- `repeat(item, count)` and `generate(count, i => i * i)` make lists.

### Lazy sequences
- `items.iterate()` gives an `Iterate<T>` over a collection. Every `Iterate` has `map`, `filter`, `take`, `drop`, `take_while`,
  `enumerate`, `zip`, `flat_map` and `chunks`, which do their work only as elements are asked for.
- `to_list`, `fold`, `find`, `any`, `all`, `count` and `for` ask for them.
- `iterate(start, next)` repeats a function without end, and `items.iterate().cycle()` repeats a collection.
  `unfold(start, step)` calls `step` with a state, and ends when it gives `none` and not an element and a new state.
- An `Iterate` is used up by going over it, and belongs to one domain. Use it for long or endless sequences. For ordinary lists
  the list methods are simpler.

### More collections
| Type | Order | Use for |
|---|---|---|
| `HashMap<K, V>`, `HashSet<T>` | None promised | Speed and less memory |
| `SortedMap<K, V>`, `SortedSet<T>` | By key, which needs `Ord` | `first`, `last`, `range(from, to)`, `floor(key)`, `ceiling(key)` |
| `MultiMap<K, V>` | As added | Several values for a key |
| `Bag<T>` | As added | Counting: `count_of(item)`, `most_common(n)` |
| `BiMap<K, V>` | As added | Finding the key of a value: `key_of(value)` |
| `Deque<T>` | By position | Adding and removing at both ends |
| `PriorityQueue<T>` | Smallest first | `first` and `without_first()` |
| `BitSet` | By number | Sets of small whole numbers |
| `Grid<T>` | By row and column | Tables and games: `get(row, column)`, `set(row, column, item)` |

- All are immutable values like `Map`, compared by content, and sendable, savable or usable as a key when their parts are.
  Functions that change one give a new one. `Map` and `Set` stay the usual choice.
- A literal makes the type that is expected: `SortedSet<Int> primes = [5, 2, 3]`. `HashMap(map)` and the like convert.
- `HashMap` and `HashSet` can go through their elements in any order, but the same steps always lead to the same order. So
  pure functions stay pure.
- `floor(key)` is the last entry up to the key, and `ceiling(key)` the first one from it. `range` includes both ends.
- In a `BiMap`, a value belongs to one key. Setting it for another key removes the first pair.
- The trait `Collection<T>` has `iterate`, `length`, `contains`, `any`, `all`, `count`, `fold` and `to_list`, and all collections have it.

### Functional programming
```
enum Result<T, E> {
    Ok(T value)
    Failed(E error)
}

var! prepare = load.then(resize).then(sharpen)
var! add_tax = add_percent.partial(19)
Result<Config, IoError> result = attempt(() => try load(path))
Person moved = person with { address.city: "Cluj" }
```
- `f.then(g)` is a function that calls `f` and gives its result to `g`. It can fail with the errors of both, is pure if both are,
  and sendable if both are. `f.partial(5)` fills in the first argument.
- `attempt(work)` turns an error into a value, and `result.get()` turns it back: it gives the value or fails. `map` changes
  the value of a `Result`, and `map_error` its error. In a `Result`, `E` may be several errors: `Result<Config, IoError | JsonError>`.
  `try` and `catch` stay the usual way; a `Result` is for errors that are kept or sent on.
- `items.validate(f)` calls `f` on every element and gives a `Result<U[], E[]>`: all results, or all errors.
  `f` must have a single error type, because a list holds one type. An enum can gather several.
- `with` reaches into `data` inside `data`: `person with { address.city: "Cluj" }`.
- `memo Int paths(Int x, Int y) { ... }` remembers the results of a pure function. Its parameters must be usable as keys. Each
  domain remembers up to 10,000 results and forgets the oldest; `memo(most: 100)` changes that.
- A function that ends by returning a call of itself needs no extra stack, so it can repeat any number of times. This does not
  hold inside a block with `defer`, `use` or `scope`, or if the call is only part of the result, as in `n * f(n - 1)`.

### Constants
- The compiler computes a `const` while compiling, and may call pure functions: `const Int[] PRIMES = primes_below(1000)`.
  A panic there is a compile error, and so is a computation that takes too many steps.
- Any pure function can be used; there is no separate kind of constant function. A `pub` function must be marked `pure`.
- Constants that hold an entity, `Buffer`, `Mutex` or `Atomic` are still made while the program runs.
- `assert RATES.contains(DEFAULT_RATE)` outside any function is checked while compiling. It may use only constants.
- `embed("icon.png")` gives the `Bytes` of a file and `embed_text("help.txt")` its text. Both work only in a `const`. The path
  is written out, starts at the folder of the entry file and cannot leave it. `invar build` puts the file in the executable.

### Rules on data
```
data Percent(Int value) {
    rule "between 0 and 100": value >= 0 and value <= 100
}

Percent vat = Percent(19)
Percent chosen = try Percent(input)
```
- A rule in `data` may read only the value's own fields and must be pure, so every value that exists keeps its rules.
- If all arguments are constants, the compiler checks the rules. Otherwise, creating a value can fail with `RuleBroken`
  and needs `try` or `catch`. The same goes for `with`.
- Reading JSON that breaks a rule fails with `JsonError`, and `open` checks these rules like those of entities. Adding or
  changing one needs an upgrade step. Generated test inputs always keep them.
- `data` in an `extern` block cannot have rules, because C can fill in anything.

### Private members
- `private` before a member of a type's body lets only the same file use it. Members without it stay open. Fields in the
  header are always open, because creating the value needs them.
- A private field is saved like any other. A type in another file cannot `expose` it.

### After an action
```
store Books {
    table Loan loans
    action lend(Book book, Member member) { ... }

    after lend(book, member) {
        try mail.send(member.email, "Enjoy {book.title}")
    }
}
```
- `after` runs once the outermost action has succeeded, and never for one that was undone. It takes the action's parameters,
  and may do input and output and call other actions.
- It runs as a task of its own in the same domain. The caller does not wait for it, but the program does before it ends.
- The action stays done if `after` fails. The error is shown like one from `ui.start`, or printed if no window is open.
- It is not repeated after a crash, so it suits a notification but not something that must happen exactly once.

- In a test, `after` does not run, unless the store is made with `Books.in_memory(after: true)`. Then each call of an action
  waits until its `after` is done, so the test can check the result.
- Other outside services are passed in as a trait, so that a test can supply its own. Nothing replaces functions in secret.

### Lazy properties
- `lazy Summary summary => summarize(sales)` in an entity or store is a computed property that remembers its value. It runs
  when first read, and again only after something it read has changed.
- It always gives the same value as it would without `lazy`; only the speed differs. It must be pure and is never saved.
- Each domain, entity and store has a number that goes up with every change, also when an action is undone. Reading a lazy
  property first compares the number of the domain. Only if that differs does it check the entities and stores it read.

### Forgotten resources
- The compiler warns if a local gets a new value with a `close` function, and it is never closed, returned, stored or passed
  on. The warning suggests `use`.

### Units
```
unit EUR
unit hour

Decimal<EUR/hour> rate = 40
Decimal<hour> worked = 7.5
Decimal<EUR> pay = rate * worked
```
- `unit` declares a unit, in its usual spelling: `EUR`, `kg`, `kWh`. This is the one exception to the naming rules, and
  such names are used only inside `< >`. `Decimal` and `Float` can carry one, and it exists only while compiling.
- `+`, `-` and comparisons need the same unit on both sides. `*` and division combine units, and a plain number leaves the
  unit as it is. If all units cancel out, the result is a plain number.
- A number literal takes the unit that the context expects. Any other plain number needs `Decimal<EUR>(x)`, and `.value`
  takes the unit off.
- There is no conversion between units: `kg` and `g` are unrelated, and a program multiplies by a rate such as
  `Decimal<g/kg>`.
- A type parameter can stand for a unit: `Decimal<U> average<U: Unit>(Decimal<U>[] items)`.
- A unit is known when compiling. An amount in a currency that the user picks is `data` with a currency field.
- A store saves the plain number. Changing the unit of a field changes its type, so it needs an upgrade step.

### Web requests
- `try http.get(url)` gives a reply with `status`, `text` and `bytes`; `http.post(url, body)` sends data. Both suspend. They
  fail with `HttpError` if no reply comes. A reply such as 404 is not an error, so check `status`.
- Connections to `https` addresses are always verified. Serving requests is an open question (section 15).

### Random numbers
- `Random()` is unpredictable, and `Random(seed: 42)` gives the same numbers each time. `random.pick(1..=6)` picks from a range
  or a list, and `random.shuffle(cards)` gives a list in a new order.
- Picking changes the object, so pure functions and actions cannot do it. Pass the picked value to the action. A `Random`
  belongs to one domain; each parallel task makes its own.
- It is not meant for passwords or keys.

### Packages
```
name = "invoicing"
version = "1.2.0"

[packages]
charts = { git = "https://example.com/charts", version = "2.1.0" }
sqlite = { git = "https://example.com/sqlite", version = "3.0.0" }

[approve]
sqlite = ["unsafe", "files"]

[windows]
sign = "signtool sign /fd SHA256 /a {file}"
```
- `invar.toml` describes a project. A program without packages does not need one.
- A package is a Git repository, and its version is a tag. `invar.lock` records the exact contents, and a build stops if they
  differ. There is no central registry for now.
- A version in `[packages]` is the lowest one that is accepted. If several packages need the same one, the build takes the
  highest of those versions. If their first numbers differ, as in 1.4.0 and 2.3.0, it stops and names the packages.
- A package lists what it uses, as in `uses = ["network"]`: `files`, `network`, `programs` or `unsafe`. The compiler checks the
  list. With `unsafe` it cannot, so that approval covers everything.
- The app approves each package by name, also indirect ones. An update that uses more stops the build until it is approved.
- `invar build` runs the `sign` command on the finished file. Only the app's own `invar.toml` can set one.

### Documentation
- `///` above a declaration documents it, in Markdown. Editors show it, and `invar doc` makes pages of all `pub` items.
- Code between ` ``` ` lines runs with `invar test`, so an example that stops working is noticed.

### Finding bugs
- `log.info`, `log.warning` and `log.error` write to a file in the user's data folder, which is kept to a limited size. A
  panic is logged too. Logging is output, so pure functions and actions cannot do it.
- `debug(x)` prints the place, the expression and its value, and gives the value back. It works in pure code and actions.
  `invar build` refuses a program that contains it.
- A panic lists the calls that led to it.

### Order of work on the new generics and tasks
1. Generic types and `extend<T>`. Most of the rest needs them.
2. The pool of threads, and sharing values without copying.
3. `parallel_map`, `parallel (...)` and pipelines.
4. List functions, `Result`, joining functions and lazy sequences.
5. Collections, first `HashMap`, `SortedMap`, `Deque` and `PriorityQueue`.
6. Actors, `race`, `Limit`, `broadcast` and what is left.

## 15. Open questions
Decided: desktop, web, cloud and mobile are all targets, programs are compiled and not interpreted, web apps also work offline,
and a service can have millions of users, who work with their own data, shared data or both. How to get there is open. Each question has a proposal.

### What does the compiler produce?
- **Proposal:** machine code for desktop, servers and phones, and WebAssembly for browsers, from one intermediate form.
- LLVM makes the final code, as `--native` does already on Linux, because it covers all these targets. The cost is a large dependency and slower builds.
  Cranelift is smaller and faster, but does not make WebAssembly.
- The compiler knows which functions can suspend (section 8). It turns those into steps that can stop and go on, so tasks need
  no stacks of their own, which WebAssembly does not offer in every browser.
- The runtime library is compiled for each target. In a browser it cannot call C libraries, and it needs another place to
  save stores than a file on disk.
- The interpreter can stay for `invar test`, and to check that compiled programs give the same results.

### Where does a web app run?
- **Proposal:** in the browser, like a mobile app on a phone. Both have their own copy of the stores they use, so they
  open and work without a connection.
- The browser shows real HTML widgets, not a drawing, so that its screen readers and input methods work.

### How do copies of a store stay the same?
- **Proposal:** the server has the store that counts. A device runs an action on its copy at once and keeps the call in a
  queue. When there is a connection, the server runs the same calls in the order they arrive and sends back the changes.
- This works because an action cannot do input or output, read the clock or suspend, and is undone as a whole. So it can
  run again elsewhere. Devices send calls and not changed fields, so every `when` and `rule` is checked on the server.
- If the server refuses a call, because someone else was first, the device undoes it and tells the user. Until the server
  has answered, an action is provisional, and a view must be able to show that.
- A second run can give another result. An invoice issued offline may get another number, so numbers that leave the app,
  as on paper, must wait for the server.
- Entities made offline need an `id` that the server replaces or accepts.
- The server cannot trust the arguments of a call, such as today's date.
- A device can return after weeks with an older version of the program and a full queue. The server must still know that
  version's actions, or refuse them and say so.

### How do millions of users each keep their own data?
- **Proposal:** many small stores and not one large one, such as one for each company, family or user. The limit in section 6
  applies to each. A server loads a store when someone uses it, and stores are spread over many servers.
- Each store is a domain on one server at a time, so its actions still run one by one and its rules still hold.
- The cost: no link, rule or action reaches across stores. What concerns several of them, such as a message to another
  company, is sent and arrives later. Data that everybody shares needs the next question.
- Today an action can be lost in a power cut after it succeeded. A server must answer only once the action is on disk, and
  on more than one machine if losing a server may not lose data.

### How do millions of users share the same data?
```
shared store Market {
    table Offer offers

    action buy(Offer offer, Int amount) when offer.stock >= amount { offer.stock -= amount }
}

Offer[] found = try market.offers.find(o => o.price < 20, limit: 50)
try market.buy(found[0], 1)
```
- **Proposal:** a second kind of store, `shared store`, for data such as the offers of a marketplace or public posts. It is
  kept on servers, on disk and not in memory, in an existing database that can be spread over many machines.
- Nothing is read in secret: `find` and every action suspend and can fail, so views and pure functions cannot call them. A
  window keeps what it found in its own fields. `find` needs a limit, and the compiler reports one that no index can serve.
- What `find` gives is a copy from that moment. An action gets the latest version on the server, and checks `when` and the
  rules there. Actions that touch the same entities run one after another, and others run at the same time.
- So a rule may read only its own entity and those that it links to. A rule that reads a whole table, or a number that every
  action changes, would make all users wait for each other, and is a compile error.
- Without a connection, what was found before can still be read, but actions fail. Nobody can promise the last item in stock
  to someone who is offline.
- An app can use both kinds: a customer's drafts and settings in a store that works offline, and the offers in a shared one.
  An entity cannot link from one to the other, but can keep an `Id`.

| | `store` | `shared store` |
|---|---|---|
| For | The data of one user, family or company | Data that everybody uses |
| Size | Held in memory | As large as the database |
| Offline | Reading and actions | Only what was read before |
| Rules | Any | The entity and its links |

### Who is the user?
- **Proposal:** access belongs to a store. Whoever may open it gets a copy of all of it, so what some of its users must not see
  belongs in another store. The server passes the user to each action, so that `when` can refuse it.
- A `shared store` is different: everybody can reach it, so each table must say who may find which entities. How is open.
- How people sign in is open.

### How do other programs call a cloud service?
- **Proposal:** `http.serve` takes a function from a request to a reply, with `data` types as JSON.

### How does one view fit every screen?
- **Proposal:** the same widgets everywhere, and a view can read the width of its window, as it reads `ui.today`.
- Widgets need sizes that suit touch. Shortcuts do nothing without a keyboard. The dialogs for files need a counterpart
  on the web, where files are uploaded and downloaded, and on phones.
- A phone or browser can end an app without warning, so everything queued must be saved when the app leaves the screen.

### What if a target lacks something?
- **Proposal:** `invar build --target` names the target, and using something that it lacks, such as a C library that is not
  there, is a compile error and not a failure while running.

### In what order?
- **Proposal:**
  1. Machine code for desktop.
  2. WebAssembly, with a web app that works offline and has no server.
  3. A server with one store, and copies that follow it.
  4. Many stores on many servers.
  5. Shared stores.
  6. Android, then iOS. Building for iOS needs a Mac, and macOS itself is not supported yet (section 12).
