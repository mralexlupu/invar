import std.ui

object Counter {
    var count: Int = 0

    fn increment(self) { self.count += 1 }
}

fn view(state: Counter) -> ui.View {
    ui.Column(spacing: 8, children: [
        ui.Text("Count: {state.count}"),
        ui.Button("Add one", on_click: || state.increment()),
        if state.count >= 10 => ui.Text("That's plenty."),
    ])
}

fn main() -> Result<Unit, ui.UiError> {
    ui.run(title: "Counter", state: |_| Counter(), view: view)
}
