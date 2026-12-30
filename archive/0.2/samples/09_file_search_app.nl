data Hit { path: String, line: Int }

// Runs in parallel, outside the UI domain. It can only send values back.
func search(root: String, query: String, out: Sender<Hit>) {
    defer out.close()
    for path in fs.walk(root) {
        text = fs.read_text(path) catch continue    // skip unreadable files
        for (index, line) in text.lines().enumerate() {
            if line.contains(query) { out.send(Hit(path, index + 1)) }
        }
    }
}

object Search {
    var query = ""
    var hits: [Hit] = []
    var job: Task? = none

    func begin() {
        job?.cancel()
        hits = []
        job = ui.start(collect)
    }

    func collect() {
        wanted = query    // stays fixed if the user keeps typing
        (sender, receiver) = channel<Hit>(capacity: 64)
        scope s {
            s.spawn(() => search(".", wanted, sender))
            for hit in receiver { hits += [hit] }
        }    // cancelling this task also cancels the parallel search
    }

    view {
        Column(spacing: 8) {
            TextField(bind: query)
            Button("Search", begin)
            Text("{hits.length} matches")
            Scroll(grow: 1) {
                for hit in hits { Text("{hit.path}:{hit.line}") }
            }
        }
    }
}

try ui.run("File search", Search())
