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

**Status:** early design. The specification is a draft, and Invar is a working name. The parser reads all the
samples. The type checker covers variables, functions, optionals, errors, data, enums and traits, but not yet entities,
stores, windows or parallel code; it says so when a file uses them. Programs cannot run yet. Tests pass on Linux.

- [SPEC.md](SPEC.md): the language
- [samples/](samples): example programs, including an [invoicing app](samples/12_invoicing_app.invar)
- [compiler/](compiler): the compiler, written in Rust
- [archive/](archive): earlier drafts

To build and test the compiler, install [Rust](https://rustup.rs), then:

```
cd compiler
cargo test
cargo run -- check ../samples/12_invoicing_app.invar
```

On Windows, Smart App Control blocks programs you compile yourself. WSL is one way to run them.

## License

Copyright (C) 2026 Alex Lupu

Invar is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as
published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
It comes with no warranty. See [LICENSE](LICENSE) for the full text.

Programs you write in Invar are yours to license as you choose, including as closed source. The
[runtime exception](LICENSE-EXCEPTION) allows this even though they contain Invar's runtime and standard library.
