import std.fs
import std.ui

struct Hit { path: String, line: Int }

// Runs in parallel, outside the UI domain. It can only send values back.
fn search(root: String, query: String, out: Sender<Hit>) {
    defer out.close()
    for path in fs.walk(root) {
        let text = fs.read_text(path) else { continue }    // skip unreadable files
        for (index, line) in text.lines().enumerate() {
            if line.contains(query) { out.send(Hit(path: path, line: index + 1)) }
        }
    }
}

object SearchState {
    scope: Scope
    var query: String = ""
    var job: Task<Unit>? = None
    hits: MutList<Hit> = MutList()

    fn begin(self) {
        if let old = self.job { old.cancel() }
        self.hits.clear()
        let query = self.query
        self.job = Some(self.scope.start(|| self.collect(query)))
    }

    fn collect(self, query: String) {
        let (sender, receiver) = channel<Hit>(capacity: 64)
        scope s {
            s.spawn(|| search(".", query, sender))
            for hit in receiver { self.hits.push(hit) }
        }   // cancelling this task also cancels the parallel search
    }
}

fn view(state: SearchState) -> ui.View {
    ui.Column(spacing: 8, children: [
        ui.TextField(value: state.query, on_change: |text| { state.query = text }),
        ui.Button("Search", on_click: || state.begin()),
        ui.Text("{state.hits.len()} matches"),
        ui.ScrollList(items: state.hits.freeze(), row: |hit| ui.Text("{hit.path}:{hit.line}")),
    ])
}

fn main() -> Result<Unit, ui.UiError> {
    // `app` is a scope that lives as long as the window.
    ui.run(title: "File search", state: |app| SearchState(scope: app), view: view)
}
