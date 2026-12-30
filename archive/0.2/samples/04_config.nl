data Config { theme = "light", font_size = 14 }
data BadFontSize { size: Int }

// Inferred: Config fails IoError | JsonError | BadFontSize
func load(path: String) {
    text = try fs.read_text(path)
    loaded: Config = try json.decode(text)
    if loaded.font_size < 6 { fail BadFontSize(loaded.font_size) }
    return loaded
}

config = load("config.json") catch e {
    print("Using defaults: {e}")
    Config()
}
larger = config with { font_size: config.font_size + 2 }
print("{larger.theme}, {larger.font_size}")
