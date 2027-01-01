//! Finds files. The runtime of compiled programs uses this file too.

use crate::hub::Token;

/// Every file in a folder and the folders inside it, in the order of their names.
pub(crate) fn find_files(folder: String, token: &Token) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![std::path::PathBuf::from(folder)];
    while let Some(folder) = folders.pop()
        && !token.is_cancelled()
    {
        // One that cannot be read counts as empty.
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut inside = Vec::new();
        for entry in entries {
            // A link to a folder could lead back here, so links are not followed.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => inside.push(entry.path()),
                Ok(kind) if kind.is_file() => found.extend(entry.path().to_str().map(String::from)),
                _ => {}
            }
        }
        folders.extend(inside.into_iter().rev());
    }
    found
}
