trait Describe {
    func describe(): String
}

data Book: Describe {
    title: String
    pages: Int

    func describe() => "{title}, {pages} pages"
}

func largest<T: Ord>(items: [T]): T? {
    var best = items.first ?? return none
    for item in items {
        if item > best { best = item }
    }
    return best
}

things: [Describe] = [Book("Dune", 612)]
for thing in things { print(thing.describe()) }

biggest = largest([3, 9, 4])
if biggest != none { print("{biggest}") }
