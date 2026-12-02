/// The sum of the lines of an order.
public func orderTotal(_ lines: [Line]) -> Double {
    var total = 0.0
    for l in lines {
        total += lineTotal(l)
    }
    return total
}
