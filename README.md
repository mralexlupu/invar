# Invar

A strict, type-safe language for desktop apps, modelled on real-world things and their rules.

```
entity Book(String title) {
    Member? borrower
    Date? due

    rule "a lent book has a due date": borrower == none or due != none

    action lend(Member member, Date today) when borrower == none {
        borrower = member
        due = today.plus_days(14)
    }
}
```

**Status:** early design. The specification is a draft, and Invar is a working name. The parser reads all the samples.
The type checker covers everything except a few parts of the library; it says so when a file uses them. An interpreter
runs programs, their windows and their tests, with the same exceptions. Parallel tasks and channels work. Still missing
are tasks in the same domain (`s.start`, `ui.start`), so a window does not respond while its code waits, and also
sending closures, `Mutex`, `Atomic`, `Set` and buffers. The interpreter saves stores to disk and
upgrades files of older versions, and calls C functions that take numbers, text and handles. `invar build` makes one
executable from a program, on Linux and Windows; it contains the interpreter and the source. Tests run on Linux and
Windows for every push, but no window has been opened on Windows yet. Memory in circles of references is freed too,
but in one go, so with very many objects it can briefly hold up the program.

- [SPEC.md](SPEC.md): the language
- [samples/](samples): example programs, including an [invoicing app](samples/12_invoicing_app.invar) and a
  [program of several files](samples/14_library)
- [compiler/](compiler): the compiler, written in Rust
- [archive/](archive): earlier drafts

To build and test the compiler, install [Rust](https://rustup.rs), then:

```
cd compiler
cargo test
cargo run -- run ../samples/03_shapes.invar
cargo run -- run ../samples/08_todo_app.invar
cargo run -- test ../samples/12_invoicing_app.invar
cargo run -- check ../samples/12_invoicing_app.invar
cargo run --release -- build ../samples/12_invoicing_app.invar -o invoicing
```

On Windows, Smart App Control blocks programs you compile yourself. WSL is one way to run them, and it can show windows too.

## License

Copyright (C) 2026 Alex Lupu

Invar is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as
published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
It comes with no warranty. See [LICENSE](LICENSE) for the full text.

Programs you write in Invar are yours to license as you choose, including as closed source. The
[runtime exception](LICENSE-EXCEPTION) allows this even though they contain Invar's runtime and standard library.
