import std.env
import std.fs

enum AppError {
    MissingArgument
    Io(from IoError)
}

fn main() -> Result<Unit, AppError> {
    let path = env.args().get(1) else { return Err(.MissingArgument) }
    let text = fs.read_text(path)?

    let counts: MutMap<String, Int> = MutMap()
    for word in text.lowercase().split_whitespace() {
        counts.set(word, (counts.get(word) ?? 0) + 1)
    }

    let sorted = counts.entries().sort_by(|e| -e.value)
    for entry in sorted.take(10) {
        print("{entry.value}  {entry.key}")
    }
    Ok(())
}
