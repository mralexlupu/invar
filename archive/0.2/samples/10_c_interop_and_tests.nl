extern "C" {
    func abs(value: Int32): Int32
}

// none for the one input C's abs() cannot represent.
pub func c_abs(value: Int32): Int32? {
    if value == Int32.min { return none }
    return unsafe { abs(value) }
}

test "absolute value" {
    assert c_abs(-5) == 5
    assert c_abs(Int32.min) == none
}

test "never negative" for value: Int32 {
    result = c_abs(value)
    assert result == none or result >= 0
}
