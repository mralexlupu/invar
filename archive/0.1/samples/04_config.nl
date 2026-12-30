import std.fs
import std.json

struct Config {
    theme: String
    font_size: Int
}

enum ConfigError {
    Io(from IoError)
    Json(from JsonError)
    BadFontSize(size: Int)
}

fn load(path: String) -> Result<Config, ConfigError> {
    let text = fs.read_text(path)?
    let config = json.decode<Config>(text)?
    if config.font_size < 6 {
        return Err(.BadFontSize(config.font_size))
    }
    Ok(config)
}

fn main() {
    let config = match load("config.json") {
        Ok(c) => c
        Err(e) => {
            print("Using defaults: {e}")
            Config(theme: "light", font_size: 14)
        }
    }
    let larger = config with { font_size: config.font_size + 2 }
    print("{larger.theme}, {larger.font_size}")
}
