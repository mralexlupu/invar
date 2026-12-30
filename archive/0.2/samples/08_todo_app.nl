data Todo { text: String, done = false }

object Todos {
    var items: [Todo] = []
    var draft = ""

    func add() {
        if draft.is_blank() { return }
        items += [Todo(draft)]
        draft = ""
    }

    // A failed write shows the default error dialog.
    func save() {
        try fs.write_text("todos.json", json.encode(items))
    }

    view {
        Column(spacing: 8) {
            TextField(bind: draft)
            Button("Add", add)
            for var todo in items {
                Checkbox(todo.text, bind: todo.done)
            }
            Button("Save", save)
        }
    }
}

try ui.run("Todos", Todos())
