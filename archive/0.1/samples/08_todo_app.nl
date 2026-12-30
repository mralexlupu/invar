import std.fs
import std.json
import std.ui

struct Todo { id: Int, text: String, done: Bool }

object TodoState {
    var items: List<Todo> = []
    var draft: String = ""
    var next_id: Int = 1
    var error: String? = None

    fn add(self) {
        if self.draft.trim().is_empty() { return }
        self.items = self.items + [Todo(id: self.next_id, text: self.draft, done: false)]
        self.next_id += 1
        self.draft = ""
    }

    fn toggle(self, id: Int) {
        self.items = [for t in self.items => if t.id == id { t with { done: !t.done } } else { t }]
    }

    // Suspends while writing; the window stays responsive.
    fn save(self) {
        self.error = match fs.write_text("todos.json", json.encode(self.items)) {
            Ok(_)  => None
            Err(e) => Some("Could not save: {e}")
        }
    }
}

fn todo_row(state: TodoState, todo: Todo) -> ui.View {
    ui.Checkbox(todo.text, checked: todo.done, on_change: |_| state.toggle(todo.id))
}

fn view(state: TodoState) -> ui.View {
    ui.Column(spacing: 8, children: [
        ui.TextField(value: state.draft, on_change: |text| { state.draft = text }),
        ui.Button("Add", on_click: || state.add()),
        for todo in state.items => todo_row(state, todo),
        ui.Button("Save", on_click: || state.save()),
        if let message = state.error => ui.Text(message),
    ])
}

fn main() -> Result<Unit, ui.UiError> {
    ui.run(title: "Todos", state: |_| TodoState(), view: view)
}
