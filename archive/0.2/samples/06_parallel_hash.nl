data FileHash { path: String, digest: String }

func hash_file(path: String) {
    bytes = try fs.read_bytes(path)
    return FileHash(path, hash.sha256(bytes).hex())
}

func hash_all(paths: [String]) {
    scope s {
        // `path` is a constant String, so it may cross into a parallel task.
        tasks = paths.map(path => s.spawn(() => try hash_file(path)))
        return try tasks.map(task => try task.join())
    }
}

for result in try hash_all(["a.bin", "b.bin"]) {
    print("{result.digest}  {result.path}")
}
