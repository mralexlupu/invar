object Counter {
    var count = 0

    func increment() { count += 1 }

    view {
        Column(spacing: 8) {
            Text("Count: {count}")
            Button("Add one", increment)
            if count >= 10 { Text("That's plenty.") }
        }
    }
}

try ui.run("Counter", Counter())
