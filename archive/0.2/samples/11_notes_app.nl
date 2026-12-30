type NoteId = distinct Int

data Note { id: NoteId, title = "Untitled", body = "" }

object Notes {
    var all: [Note] = []
    var saved: [Note] = []
    var selected: NoteId? = none
    var next_id = 1

    unsaved => all != saved

    func create() {
        id = NoteId(next_id)
        next_id += 1
        all += [Note(id)]
        selected = id
    }

    func save() {
        snapshot = all    // edits made during the write still count as unsaved
        try fs.write_text("notes.json", json.encode(snapshot))
        saved = snapshot
    }

    view {
        Row(spacing: 12) {
            Column(width: 160, spacing: 4) {
                Button("New note", create)
                for note in all {
                    ListItem(note.title, key: note.id, selected: note.id == selected,
                        on_click: () => { selected = note.id })
                }
            }
            Column(grow: 1, spacing: 8) {
                if selected == none { Text("Select or create a note") }
                for var note in all {
                    if note.id == selected {
                        TextField(bind: note.title, key: note.id)
                        TextArea(bind: note.body, key: note.id, grow: 1)
                    }
                }
                Button(if unsaved { "Save *" } else { "Save" }, save)
            }
        }
    }
}

try ui.run("Notes", Notes())
