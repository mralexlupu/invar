# Invar

A strict, type-safe language for desktop, web, cloud and mobile apps, modelled on real-world things and their rules.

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

**Status:** early design. Only desktop apps work so far; web, cloud and mobile are goals, with
[open questions](SPEC.md#15-open-questions). The specification is a draft, and Invar is a working name. The parser reads all the samples.
The type checker says so when a file uses something that it does not support yet. An interpreter
runs programs, their windows and their tests, with the same exceptions. Tasks and channels work, and a window responds
while its code waits and can be used without a mouse. Text can be written with input methods, but no one has tried a real one yet, and
screen readers are still to come. The
interpreter saves stores to disk and upgrades files of older versions, and calls C functions that take numbers, text
and handles. `invar build` makes one executable from a program, on Linux and Windows; it contains the interpreter and
the source. On Linux, `invar build --native` makes real machine code with LLVM, so far only from programs that use numbers,
text, `data`, enums, optionals, errors, lists, maps, sets, closures, functions, conditions and loops. Tests run on Linux and Windows for every push, but no window has been opened on Windows yet. Memory in
circles of references is freed in small steps.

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
cargo run --release -- build --native ../samples/01_hello.invar -o hello
```

`--native`, and its tests, need `clang` 15 or newer; it was tried with 18.

On Windows, Smart App Control blocks programs you compile yourself. WSL is one way to run them, and it can show windows too.

## License

Copyright (C) 2026 Alex Lupu

Invar is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as
published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
It comes with no warranty. See [LICENSE](LICENSE) for the full text.

Programs you write in Invar are yours to license as you choose, including as closed source. The
[runtime exception](LICENSE-EXCEPTION) allows this even though they contain Invar's runtime and standard library.
