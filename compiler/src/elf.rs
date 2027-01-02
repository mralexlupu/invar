//! Adds functions and a program to a shared library for Linux, as a linker would.
//!
//! Everything new is in one part that is loaded behind the others: the tables that say what the library has, which had no
//! room to grow where they were, then the code, then the program. What was there before stays in its place, so nothing in
//! it has to change, except for where it says that those tables are.

const PROGRAM_ENTRY: usize = 56;
const SECTION_ENTRY: usize = 64;
const SYMBOL: usize = 24;

const LOADED: u32 = 1;
const DYNAMIC: u32 = 2;
const OWN_ENTRIES: u32 = 6;

// What the dynamic part says, by its numbers.
const HASH: u64 = 4;
const STRINGS: u64 = 5;
const SYMBOLS: u64 = 6;
const STRINGS_SIZE: u64 = 10;
const GNU_HASH: u64 = 0x6fff_fef5;
const VERSIONS: u64 = 0x6fff_fff0;

// Kinds of sections.
const SYMBOLS_SECTION: u32 = 11;
const GNU_HASH_SECTION: u32 = 0x6fff_fff6;
const VERSIONS_SECTION: u32 = 0x6fff_ffff;

/// What is added to a library.
pub struct Addition<'n> {
    /// The functions that others can call.
    pub names: Vec<&'n str>,
    /// Functions that the library has already, and that others can call too.
    pub kept: &'n [&'n str],
    /// What the new functions call.
    pub runtime: &'n str,
    /// The section with two numbers: how far the program is from them, and its length.
    pub place: &'n str,
    pub program: Vec<u8>,
    /// What follows the program at the very end of the file.
    pub trailer: Vec<u8>,
}

struct File(Vec<u8>);

impl File {
    fn bytes(&self, at: usize, size: usize) -> Option<&[u8]> {
        self.0.get(at..at.checked_add(size)?)
    }
    fn half(&self, at: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.bytes(at, 2)?.try_into().ok()?))
    }
    fn word(&self, at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(at, 4)?.try_into().ok()?))
    }
    fn long(&self, at: usize) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(at, 8)?.try_into().ok()?))
    }
    fn size(&self, at: usize) -> Option<usize> {
        self.long(at)?.try_into().ok()
    }
    fn set(&mut self, at: usize, bytes: &[u8]) -> Option<()> {
        self.0.get_mut(at..at.checked_add(bytes.len())?)?.copy_from_slice(bytes);
        Some(())
    }
    fn text(&self, at: usize) -> Option<&[u8]> {
        self.0.get(at..)?.split(|b| *b == 0).next()
    }
    /// Where in the file something is that the system loads to `address`.
    fn place(&self, parts: &[usize], address: u64) -> Option<usize> {
        parts.iter().find_map(|&part| {
            let inside = address.checked_sub(self.long(part + 16)?)?;
            (self.word(part)? == LOADED && inside < self.long(part + 32)?).then_some(())?;
            usize::try_from(self.long(part + 8)? + inside).ok()
        })
    }
}

/// How the system's loader finds a name.
fn hash(name: &[u8]) -> u32 {
    name.iter().fold(5381, |h: u32, b| h.wrapping_mul(33).wrapping_add((*b).into()))
}

/// Gives the new library. `code` makes the code of the new functions, and says where each starts. It gets the distance
/// from its first byte to the function that they call.
pub fn add(library: Vec<u8>, addition: &Addition, code: impl FnOnce(i64) -> Result<(Vec<u8>, Vec<u32>), String>) -> Result<Vec<u8>, String> {
    let damaged = || "the runtime for libraries is damaged; install Sorrel again".to_string();
    let mut file = File(library);
    let plan = Plan::new(&file).ok_or_else(damaged)?;
    let missing: Vec<_> = plan.symbols(&file).ok_or_else(damaged)?.into_iter().filter(|s| !s.is_here).map(|s| s.name).collect();
    if let Some(name) = addition.names.iter().find(|n| missing.iter().any(|m| m == n.as_bytes())) {
        return Err(format!("a library cannot have a function named `{name}`, because the system has one that the library itself needs; rename it"));
    }
    plan.add(&mut file, addition, code).unwrap_or_else(|| Err(damaged()))?;
    Ok(file.0)
}

struct Symbol {
    at: usize,
    name: Vec<u8>,
    address: u64,
    /// It is not one that the library needs from elsewhere.
    is_here: bool,
}

/// Where things are in the file.
struct Plan {
    parts: Vec<usize>,
    sections: Vec<usize>,
    dynamic: (usize, usize),
    /// Place and size.
    symbols: (usize, usize),
    strings: (usize, usize),
    versions: Option<usize>,
}

impl Plan {
    fn new(file: &File) -> Option<Plan> {
        // 64 bits, and the lowest byte first.
        if !file.0.starts_with(b"\x7fELF\x02\x01") || usize::from(file.half(54)?) != PROGRAM_ENTRY || usize::from(file.half(58)?) != SECTION_ENTRY {
            return None;
        }
        let list = |start: usize, count: u16, size: usize| (0..usize::from(count)).map(|i| start + i * size).collect::<Vec<_>>();
        let parts = list(file.size(32)?, file.half(56)?, PROGRAM_ENTRY);
        let sections = list(file.size(40)?, file.half(60)?, SECTION_ENTRY);
        let dynamic = *parts.iter().find(|p| file.word(**p) == Some(DYNAMIC))?;
        let dynamic = (file.size(dynamic + 8)?, file.size(dynamic + 32)?);
        let says = |tag: u64| (0..dynamic.1 / 16).map(|i| dynamic.0 + i * 16).find(|at| file.long(*at) == Some(tag)).and_then(|at| file.long(at + 8));
        let symbols = *sections.iter().find(|s| file.word(**s + 4) == Some(SYMBOLS_SECTION))?;
        let plan = Plan {
            dynamic,
            symbols: (file.place(&parts, says(SYMBOLS)?)?, file.size(symbols + 32)?),
            strings: (file.place(&parts, says(STRINGS)?)?, says(STRINGS_SIZE)?.try_into().ok()?),
            versions: match says(VERSIONS) {
                Some(address) => Some(file.place(&parts, address)?),
                None => None,
            },
            parts,
            sections,
        };
        Some(plan)
    }

    fn symbols(&self, file: &File) -> Option<Vec<Symbol>> {
        (1..self.symbols.1 / SYMBOL).map(|i| {
            let at = self.symbols.0 + i * SYMBOL;
            let name = file.text(self.strings.0 + file.word(at)? as usize)?.to_vec();
            Some(Symbol { at, name, address: file.long(at + 8)?, is_here: file.half(at + 6)? != 0 })
        }).collect()
    }

    /// `None` if the file is not what it should be.
    fn add(&self, file: &mut File, addition: &Addition, code: impl FnOnce(i64) -> Result<(Vec<u8>, Vec<u32>), String>) -> Option<Result<(), String>> {
        let known = self.symbols(file)?;
        let named = |name: &str| known.iter().find(|s| s.is_here && s.name == name.as_bytes());
        let runtime = named(addition.runtime)?;
        let section_names = file.size(self.sections.get(usize::from(file.half(62)?))? + 24)?;
        let place = *self.sections.iter().find(|s| file.word(**s).and_then(|n| file.text(section_names + n as usize)) == Some(addition.place.as_bytes()))?;
        let (place_address, place_at) = (file.long(place + 16)?, file.size(place + 24)?);

        let loaded = || self.parts.iter().filter(|p| file.word(**p) == Some(LOADED));
        let align = loaded().filter_map(|p| file.long(p + 48)).max()?.max(4096);
        let base = loaded().filter_map(|p| Some(file.long(p + 16)? + file.long(p + 40)?)).max()?.next_multiple_of(align);
        let start = file.0.len().next_multiple_of(align as usize);

        // Names, and the symbols that will get them.
        let old = self.symbols.1 / SYMBOL;
        let mut strings = file.bytes(self.strings.0, self.strings.1)?.to_vec();
        let all: Vec<&str> = addition.names.iter().chain(addition.kept).copied().collect();
        let places: Vec<u32> = all.iter().map(|name| {
            let at = strings.len() as u32;
            strings.extend(name.as_bytes());
            strings.push(0);
            at
        }).collect();

        // One list with all names, which is enough for so few.
        let mut hashes: Vec<u8> = [1, old as u32, 1, 0].into_iter().flat_map(u32::to_le_bytes).collect();
        hashes.extend(u64::MAX.to_le_bytes());
        hashes.extend((old as u32).to_le_bytes());
        for (i, name) in all.iter().enumerate() {
            let is_last = i + 1 == all.len();
            hashes.extend((hash(name.as_bytes()) & !1 | u32::from(is_last)).to_le_bytes());
        }

        let mut versions = Vec::new();
        if let Some(at) = self.versions {
            versions = file.bytes(at, old * 2)?.to_vec();
            // Each new one is for everyone, without a version.
            versions.extend([1, 0].repeat(all.len()));
        }

        // Where everything goes, from the start of the new part.
        let mut end = 0usize;
        let mut reserve = |size: usize, align: usize| {
            let at = end.next_multiple_of(align);
            end = at + size;
            at
        };
        let parts_at = reserve((self.parts.len() + 1) * PROGRAM_ENTRY, 8);
        let symbols_at = reserve((old + all.len()) * SYMBOL, 8);
        let hashes_at = reserve(hashes.len(), 8);
        let versions_at = reserve(versions.len(), 2);
        let strings_at = reserve(strings.len(), 1);
        let sections_at = reserve((self.sections.len() + 1) * SECTION_ENTRY, 8);
        let code_at = reserve(0, 16);
        let (code, offsets) = match code(runtime.address as i64 - (base + code_at as u64) as i64) {
            Ok(made) => made,
            Err(problem) => return Some(Err(problem)),
        };
        reserve(code.len(), 1);
        let program_at = reserve(addition.program.len(), 16);
        let size = reserve(addition.trailer.len(), 1) + addition.trailer.len();
        let address = |at: usize| base + at as u64;

        let mut symbols = file.bytes(self.symbols.0, self.symbols.1)?.to_vec();
        for (i, name_at) in places.iter().enumerate() {
            let mut symbol = match offsets.get(i) {
                Some(offset) => {
                    let next = offsets.get(i + 1).map_or(code.len(), |o| *o as usize);
                    // A function that everyone can use, in the section that is added below.
                    let mut symbol = vec![0, 0, 0, 0, 0x12, 0];
                    symbol.extend((self.sections.len() as u16).to_le_bytes());
                    symbol.extend(address(code_at + *offset as usize).to_le_bytes());
                    symbol.extend((next as u64 - u64::from(*offset)).to_le_bytes());
                    symbol
                }
                None => file.bytes(named(all[i])?.at, SYMBOL)?.to_vec(),
            };
            symbol[..4].copy_from_slice(&name_at.to_le_bytes());
            symbols.extend(symbol);
        }

        // The parts of the file that are loaded, with the new one.
        let mut parts = Vec::new();
        let parts_size = ((self.parts.len() + 1) * PROGRAM_ENTRY) as u64;
        for part in &self.parts {
            if file.word(*part)? == OWN_ENTRIES {
                let at = address(parts_at);
                parts.extend(file.bytes(*part, 8)?);
                parts.extend([(start + parts_at) as u64, at, at, parts_size, parts_size, 8].into_iter().flat_map(u64::to_le_bytes));
            } else {
                parts.extend(file.bytes(*part, PROGRAM_ENTRY)?);
            }
        }
        // To be read and run.
        parts.extend([LOADED, 5].into_iter().flat_map(u32::to_le_bytes));
        parts.extend([start as u64, base, base, size as u64, size as u64, align].into_iter().flat_map(u64::to_le_bytes));

        // Only linkers read the sections.
        let strings_section = self.sections.iter().position(|s| file.word(s + 4) == Some(SYMBOLS_SECTION)).and_then(|i| file.word(self.sections[i] + 40))?;
        let mut sections = Vec::new();
        for (i, section) in self.sections.iter().enumerate() {
            let mut entry = file.bytes(*section, SECTION_ENTRY)?.to_vec();
            let moved = match file.word(section + 4)? {
                SYMBOLS_SECTION => Some((symbols_at, symbols.len())),
                GNU_HASH_SECTION => Some((hashes_at, hashes.len())),
                VERSIONS_SECTION => Some((versions_at, versions.len())),
                _ if i == strings_section as usize => Some((strings_at, strings.len())),
                _ => None,
            };
            if let Some((at, size)) = moved {
                entry[16..40].copy_from_slice(&[address(at), (start + at) as u64, size as u64].map(u64::to_le_bytes).concat());
            }
            sections.extend(entry);
        }
        // The new code, under the name of the other code.
        let other = self.sections.iter().filter(|s| file.word(**s + 4) == Some(1) && file.long(**s + 8) == Some(6)).max_by_key(|s| file.long(**s + 32))?;
        sections.extend([file.word(*other)?, 1].into_iter().flat_map(u32::to_le_bytes));
        sections.extend([6, address(code_at), (start + code_at) as u64, code.len() as u64, 0, 16, 0].into_iter().flat_map(u64::to_le_bytes));

        // Where the tables are now. A table for older systems would not have the new names, so it goes.
        let mut entries: Vec<[u64; 2]> = Vec::new();
        for i in 0..self.dynamic.1 / 16 {
            let at = self.dynamic.0 + i * 16;
            let (tag, value) = (file.long(at)?, file.long(at + 8)?);
            let value = match tag {
                HASH => continue,
                STRINGS => address(strings_at),
                STRINGS_SIZE => strings.len() as u64,
                SYMBOLS => address(symbols_at),
                GNU_HASH => address(hashes_at),
                VERSIONS => address(versions_at),
                _ => value,
            };
            entries.push([tag, value]);
        }
        if !entries.iter().any(|e| e[0] == GNU_HASH) {
            return None;
        }
        entries.resize(self.dynamic.1 / 16, [0, 0]);
        let entries: Vec<u8> = entries.into_iter().flatten().flat_map(u64::to_le_bytes).collect();
        let distance = address(program_at).wrapping_sub(place_address);

        file.set(self.dynamic.0, &entries)?;
        file.set(place_at, &[distance, addition.program.len() as u64].map(u64::to_le_bytes).concat())?;
        file.set(32, &((start + parts_at) as u64).to_le_bytes())?;
        file.set(40, &((start + sections_at) as u64).to_le_bytes())?;
        file.set(56, &(self.parts.len() as u16 + 1).to_le_bytes())?;
        file.set(60, &(self.sections.len() as u16 + 1).to_le_bytes())?;
        file.0.resize(start + size, 0);
        for (at, bytes) in [
            (parts_at, &parts),
            (symbols_at, &symbols),
            (hashes_at, &hashes),
            (versions_at, &versions),
            (strings_at, &strings),
            (sections_at, &sections),
            (code_at, &code),
            (program_at, &addition.program),
            (size - addition.trailer.len(), &addition.trailer),
        ] {
            file.set(start + at, bytes)?;
        }
        Some(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_a_library_is_refused() {
        let addition = Addition { names: vec!["f"], kept: &[], runtime: "r", place: "p", program: vec![1], trailer: vec![2] };
        for file in [&b""[..], b"MZ", b"\x7fELF\x02\x01", &[b"\x7fELF\x02\x01".as_slice(), &[0xff; 200]].concat(), &[b"\x7fELF\x02\x01".as_slice(), &[0; 200]].concat()] {
            assert!(add(file.to_vec(), &addition, |_| Ok((Vec::new(), Vec::new()))).is_err_and(|e| e.contains("damaged")));
        }
    }
}
