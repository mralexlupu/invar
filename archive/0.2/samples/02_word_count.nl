data MissingArgument

func count_words(words: [String]) {
    var counts: [String: Int] = [:]
    for word in words {
        counts[word] = (counts[word] ?? 0) + 1
    }
    return counts
}

path = env.args.get(1) ?? fail MissingArgument()
text = try fs.read_text(path)
words = text.lowercase().split_whitespace()

for entry in count_words(words).entries().sort_by(e => -e.value).take(10) {
    print("{entry.value}  {entry.key}")
}
