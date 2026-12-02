/// Prices an order line: bulk discount, VIP discount, validation.
public enum PricingError: Error {
    case invalidQuantity
}

public func lineTotal(unitCents: Int, qty: Int, vip: Bool = false) throws -> Int {
    if qty <= 0 {
        throw PricingError.invalidQuantity
    }
    var total = unitCents * qty
    if qty >= 10 {
        total = total * 90 / 100
    }
    if vip {
        total -= 500
    }
    return max(total, 0)
}
