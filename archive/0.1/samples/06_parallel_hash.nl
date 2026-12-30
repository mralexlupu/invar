import std.fs
import std.hash

struct FileHash { path: String, digest: String }

fn hash_file(path: String) -> Result<FileHash, IoError> {
    let bytes = fs.read_bytes(path)?
    Ok(FileHash(path: path, digest: hash.sha256(bytes).hex()))
}

fn hash_all(paths: List<String>) -> Result<List<FileHash>, IoError> {
    let results: MutList<FileHash> = MutList()
    scope s {
        // `path` is an immutable String, so it may cross into a parallel task.
        // Capturing `results` here instead would be a compile error.
        let tasks = [for path in paths => s.spawn(|| hash_file(path))]
        for task in tasks {
            results.push(task.join()?)
        }
    }
    Ok(results.freeze())
}

fn main() -> Result<Unit, IoError> {
    for h in hash_all(["a.bin", "b.bin"])? {
        print("{h.digest}  {h.path}")
    }
    Ok(())
}
