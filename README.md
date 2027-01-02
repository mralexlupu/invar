# Sorrel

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

**Status:** early design. The specification is a draft, and Sorrel is a working name. The parser reads all the samples.
The type checker says so when a file uses something that it does not support yet. The compiler
turns programs, their windows and their tests into machine code, with the same exceptions. Tasks and channels work, and a window is
drawn on a thread of its own, so it responds while its code waits or computes, and can be used without a mouse. Text can be written with input methods, but no one has tried a real one yet, and
screen readers are still to come. The
runtime saves stores to disk and upgrades files of older versions, and calls C functions that take numbers, text
and handles. `sorrel build` makes one executable from a program, on Linux and Windows; it contains machine code and the
runtime, but not the source. Tests run on Linux and Windows for every push, but no window has been opened on Windows yet. Memory in
circles of references is freed in small steps.

- [SPEC.md](SPEC.md): the language
- [samples/](samples): example programs, including an [invoicing app](samples/12_invoicing_app.sor) and a
  [program of several files](samples/14_library)
- [compiler/](compiler): the compiler and the runtime, written in Rust. [Cranelift](https://cranelift.dev) makes the
  machine code, so no C compiler or linker is needed
- [archive/](archive): earlier drafts

To build and test the compiler, install [Rust](https://rustup.rs), then:

```
cd compiler
cargo test
cargo run -- run ../samples/03_shapes.sor
cargo run -- run ../samples/08_todo_app.sor
cargo run -- test ../samples/12_invoicing_app.sor
cargo run -- check ../samples/12_invoicing_app.sor
cargo run --release -- build ../samples/12_invoicing_app.sor -o invoicing
```

On Windows, Smart App Control blocks programs you compile yourself. WSL is one way to run them, and it can show windows too.

## License

Copyright (C) 2026 Alex Lupu

Sorrel is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as
published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
It comes with no warranty. See [LICENSE](LICENSE) for the full text.

Programs you write in Sorrel are yours to license as you choose, including as closed source. The
[runtime exception](LICENSE-EXCEPTION) allows this even though they contain Sorrel's runtime and standard library.
