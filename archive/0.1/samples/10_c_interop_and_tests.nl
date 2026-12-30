extern "C" {
    fn abs(value: Int32) -> Int32
}

// None for the one input C's abs() cannot represent.
pub fn c_abs(value: Int32) -> Int32? {
    if value == Int32.min { return None }
    Some(unsafe { abs(value) })
}

test "absolute value" {
    assert(c_abs(-5) == Some(5))
    assert(c_abs(Int32.min) == None)
}
