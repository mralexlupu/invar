trait Describe {
    fn describe(self) -> String
}

struct Book { title: String, pages: Int }

impl Describe for Book {
    fn describe(self) -> String { "{self.title}, {self.pages} pages" }
}

fn largest<T: Ord>(items: List<T>) -> T? {
    var best = items.first()?
    for item in items {
        if item > best { best = item }
    }
    Some(best)
}

fn show_all(items: List<dyn Describe>) {
    for item in items { print(item.describe()) }
}

fn main() {
    show_all([Book(title: "Dune", pages: 612)])
    if let n = largest([3, 9, 4]) { print("{n}") }
}
