enum Shape {
    Circle(radius: Float)
    Rect(width: Float, height: Float)
}

fn area(shape: Shape) -> Float {
    match shape {
        .Circle(r)  => 3.14159 * r * r
        .Rect(w, h) => w * h
    }
}

fn main() {
    let shapes = [Shape.Circle(radius: 2.0), Shape.Rect(width: 3.0, height: 4.0)]
    for s in shapes {
        print("{area(s)}")
    }
}
