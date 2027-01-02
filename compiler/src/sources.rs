//! The files of a program. The first is the entry file, and the others are modules that it imports, directly or not.
//!
//! Every file has its own range of positions, so that a span says which file it is in.

use crate::ast::{File, ItemKind, Name};
use crate::diag::{Diag, Span};

pub struct Module {
    /// As imports write it, such as `notes.storage`.
    pub name: String,
    /// Where it was read from, for messages.
    pub path: String,
    pub text: String,
    pub(crate) file: File,
    /// The modules it imports: the last part of the name, and the place in the list.
    pub(crate) imports: Vec<(String, usize)>,
    /// The position of its first byte.
    pub(crate) base: usize,
}

impl Module {
    /// How messages of a built program call it. Whoever gets that should not see the folders of whoever built it.
    pub(crate) fn shown_name(&self, is_first: bool) -> String {
        if is_first { self.path.rsplit(['/', '\\']).next().unwrap_or_default().into() } else { format!("{}.invar", self.name.replace('.', "/")) }
    }
}

pub struct Sources {
    pub modules: Vec<Module>,
    /// The released versions of its stores, as `release` wrote them. Empty if there are none.
    pub versions: String,
    /// Where libraries that come with the program are. It starts as the folder of the entry file.
    pub folder: std::path::PathBuf,
    /// What is wrong with how the files are written, or with finding them.
    pub(crate) errors: Vec<Diag>,
    /// The files that constants embed, by their path from the folder of the entry file, or why one cannot be read.
    pub files: std::collections::BTreeMap<String, Result<std::sync::Arc<[u8]>, String>>,
}

/// Gives the text of a file such as `notes/storage.invar`, or says why it cannot be read.
pub type Reader<'r> = &'r mut dyn FnMut(&str) -> Result<String, String>;

impl Sources {
    /// Reads a program. `path` is the entry file, and `read` finds the modules, starting from its folder.
    pub fn load(path: &str, text: String, versions: String, read: Reader) -> Sources {
        let entry = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let entry = entry.strip_suffix(".invar").unwrap_or(entry).to_string();
        let folder = &path[..path.rfind(['/', '\\']).map_or(0, |i| i + 1)];
        let mut sources = Sources { modules: Vec::new(), versions, folder: folder.into(), errors: Vec::new(), files: Default::default() };
        sources.add(entry.clone(), path.into(), text);
        let mut next = 0;
        while next < sources.modules.len() {
            let mut written: Vec<Vec<Name>> = Vec::new();
            for item in &sources.modules[next].file.items {
                if let ItemKind::Import(path) = &item.kind {
                    written.push(path.clone());
                }
            }
            for path in written {
                let name = path.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join(".");
                let (first, last) = (&path[0], &path[path.len() - 1]);
                let span = first.span.to(last.span);
                let known = sources.modules.iter().position(|m| m.name == name);
                if known == Some(next) {
                    sources.errors.push(Diag::new(span, "a module cannot import itself"));
                    continue;
                }
                if known == Some(0) || name == entry {
                    let help = "move what both need to another file";
                    sources.errors.push(Diag::new(span, format!("`{name}` is the program's first file, so it cannot be imported")).help(help));
                    continue;
                }
                let imports = &sources.modules[next].imports;
                if let Some((_, twin)) = imports.iter().find(|(alias, _)| *alias == last.text) {
                    let twin = &sources.modules[*twin].name;
                    let diag = if *twin == name {
                        Diag::new(span, format!("`{name}` is already imported")).help("remove this line")
                    } else {
                        Diag::new(span, format!("`{twin}` and `{name}` would both be called `{}` here", last.text)).help("rename one of the files")
                    };
                    sources.errors.push(diag);
                    continue;
                }
                let place = match known {
                    Some(place) => place,
                    None => {
                        let file = format!("{}.invar", name.replace('.', "/"));
                        match read(&file) {
                            Ok(text) => sources.add(name, format!("{folder}{file}"), text),
                            Err(problem) => {
                                let help = "imports start from the folder of the program's first file";
                                sources.errors.push(Diag::new(span, format!("cannot read {file}: {problem}")).help(help));
                                continue;
                            }
                        }
                    }
                };
                sources.modules[next].imports.push((last.text.clone(), place));
            }
            next += 1;
        }
        sources.errors.sort_by_key(|d| d.span.start);
        sources
    }

    /// Reads the files that constants embed. `read` starts from the folder of the entry file.
    pub fn embed(&mut self, read: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>) {
        for module in &self.modules {
            for item in &module.file.items {
                let ItemKind::Const { value, .. } = &item.kind else { continue };
                value.visit(&mut |e| {
                    let Some(path) = e.embedded() else { return };
                    if !self.files.contains_key(path) {
                        let found = if is_inside(path) { read(path).map(Into::into) } else { Err("the path starts at the folder of the program's first file and cannot leave it; write it as in `images/icon.png`".into()) };
                        self.files.insert(path.into(), found);
                    }
                });
            }
        }
    }

    fn add(&mut self, name: String, path: String, text: String) -> usize {
        let base = self.modules.last().map_or(0, |m| m.base + m.text.len() + 1);
        let (file, errors) = crate::with_stack(|| crate::parser::parse_at(&text, base), || {});
        self.errors.extend(errors);
        self.modules.push(Module { name, path, text, file, imports: Vec::new(), base });
        self.modules.len() - 1
    }

    fn module_at(&self, position: usize) -> &Module {
        self.modules.iter().rev().find(|m| m.base <= position).unwrap_or(&self.modules[0])
    }

    /// The file that a message is about, and the message as if that were the only file.
    pub fn locate(&self, diag: &Diag) -> (&Module, Diag) {
        let module = self.module_at(diag.span.start);
        let span = Span::new(diag.span.start - module.base, diag.span.end.max(diag.span.start) - module.base);
        (module, Diag { span, ..diag.clone() })
    }

    pub fn render(&self, diag: &Diag) -> String {
        let (module, diag) = self.locate(diag);
        diag.render(&module.path, &module.text)
    }

    pub(crate) fn text_at(&self, span: Span) -> &str {
        let module = self.module_at(span.start);
        module.text.get(span.start - module.base..span.end - module.base).unwrap_or_default()
    }
}

/// Whether a path stays in the folder it starts from, on every system.
fn is_inside(path: &str) -> bool {
    !path.contains(['\\', ':', '\0']) && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// A program that is a single file.
impl From<&str> for Sources {
    fn from(text: &str) -> Self {
        Sources::load("", text.into(), String::new(), &mut |_| Err("there are no other files".into()))
    }
}
impl From<&String> for Sources {
    fn from(text: &String) -> Self {
        text.as_str().into()
    }
}
