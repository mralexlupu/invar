# Sorrel

A strict, type-safe language for desktop apps. You describe real-world things and their rules, and the compiler and
runtime hold your program to them.

```
entity Member(String name)

entity Book(String title) {
    Member? borrower
    Date? due

    rule "a lent book has a due date": borrower == none or due != none

    action lend(Member member, Date today) when borrower == none {
        borrower = member
        due = today.plus_days(14)
    }
}

store Library {
    table Book books
    table Member members

    action add_book(String title) { return books.add(Book(title)) }
    action join(String name) { return members.add(Member(name)) }
}

test "a book is lent to one member at a time" {
    Library! library = Library.in_memory()
    Book! dune = try library.add_book("Dune")
    Member! ana = try library.join("Ana")

    try dune.lend(ana, Date(2027, 1, 15))
    assert dune.due == Date(2027, 1, 29)
    assert dune.lend(ana, Date(2027, 1, 16)) fails NotAllowed
}
```

An action either completes or changes nothing. If it would break a rule, all its changes are undone.

> **Status: early design.** The language still changes, and Sorrel is a working name. It is ready to try, not to depend
> on. See [what works today](#what-works-today).

## Why Sorrel

- **No null crashes.** A value that may be missing has a type that says so, such as `Member?`, and the compiler makes
  you check it before use.
- **No data races.** Tasks run in parallel, and the compiler refuses code where they could change the same value.
- **Errors are in the types.** A call that can fail needs `try` or `catch`.
- **Saving is built in.** `Library.open("library.db")` keeps a store on disk, and files saved by older versions of your
  program are upgraded.
- **Windows are built in.** An entity can have a `view`, which is its user interface.
- **One file to ship.** `sorrel build` makes a single executable. Your users do not install anything.

Mistakes are explained where they happen:

```
error: `Member?` has no `name`
 --> app.sor:6:21
  |
6 | print(book.borrower.name)
  |                     ^^^^
  = help: it may be `none`; write `?.name` or check it first
```

## A window

This is a whole program, [samples/07_counter_app.sor](samples/07_counter_app.sor):

```
entity Counter {
    Int count

    func increment() { count += 1 }

    view {
        Column(spacing: 8) {
            Text("Count: {count}")
            Button("Add one", increment)
            if count >= 10 { Text("That's plenty.") }
        }
    }
}

try ui.run("Counter", Counter())
```

## Get started

There are no downloads yet, so you build the compiler yourself. Install [Git](https://git-scm.com) and
[Rust](https://rustup.rs), then:

```sh
git clone https://github.com/mralexlupu/invar.git sorrel
cd sorrel
cargo install --locked --path compiler
```

This installs the `sorrel` command. Try it on the samples:

```sh
sorrel run samples/03_shapes.sor
sorrel run samples/08_todo_app.sor
sorrel test samples/12_invoicing_app.sor
sorrel build samples/12_invoicing_app.sor -o invoicing
```

On Windows, Smart App Control blocks programs that you compile yourself. WSL is one way around that, and it can show
windows too.

## Commands

| Command | What it does |
|---|---|
| `sorrel check app.sor` | Looks for mistakes |
| `sorrel run app.sor` | Compiles the program and runs it |
| `sorrel test app.sor` | Compiles the tests and runs them |
| `sorrel build app.sor` | Makes an executable that runs without Sorrel |
| `sorrel build --library app.sor` | Makes a shared library and a C header, so that other languages can call its `pub ext` functions |
| `sorrel release app.sor` | Records the shape of saved stores, so that later versions can upgrade them |

## What works today

| Area | State |
|---|---|
| Linux | Works. Tests run for every change |
| Windows | Tests run for every change, but no one has opened a window there yet |
| macOS | `sorrel build` does not work yet |
| Type checker | Covers most of the language, and says so when a file uses something that it does not support yet |
| Windows and widgets | Work with mouse and keyboard, and stay responsive while the program is busy |
| Input methods | Built, but not tried with a real one yet |
| Screen readers | Not supported yet |
| C libraries | Functions that take numbers, text and handles can be called |
| Libraries for other languages | `sorrel build --library` works on Linux, for functions that take numbers, text and handles |
| Packages | Designed, not built |

The specification also lists what is [decided but not built yet](SPEC.md#14-decided-not-built-yet).

## In this repository

- [SPEC.md](SPEC.md): the language, in full
- [samples/](samples): example programs, including an [invoicing app](samples/12_invoicing_app.sor) and a
  [program of several files](samples/14_library)
- [compiler/](compiler): the compiler and the runtime, written in Rust. [Cranelift](https://cranelift.dev) makes the
  machine code, so Sorrel needs no C compiler or linker to build your programs
- [archive/](archive): earlier drafts of the language

To run the compiler's own tests, use `cargo test` in `compiler/`.

## License

Copyright (C) 2026 Alex Lupu

Sorrel is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as
published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
It comes with no warranty. See [LICENSE](LICENSE) for the full text.

Programs you write in Sorrel are yours to license as you choose, including as closed source. The
[runtime exception](LICENSE-EXCEPTION) allows this even though they contain Sorrel's runtime and standard library.
