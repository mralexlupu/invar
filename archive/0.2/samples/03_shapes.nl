enum Shape {
    Circle(radius: Float)
    Rect(width: Float, height: Float)

    area => match self {
        .Circle(r)  => 3.14159 * r * r
        .Rect(w, h) => w * h
    }
}

shapes: [Shape] = [.Circle(2.0), .Rect(3.0, 4.0)]
for shape in shapes {
    print("{shape.area}")
}
