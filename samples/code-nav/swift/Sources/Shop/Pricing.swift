/// One line of an order.
public struct Line {
    public let sku: String
    public let qty: Int
}

/// The unit price of a product.
public func priceOf(_ sku: String) -> Double {
    if sku == "A" {
        return 9.5
    }
    return 20.0
}

/// Unit price × quantity.
public func lineTotal(_ l: Line) -> Double {
    priceOf(l.sku) * Double(l.qty)
}
