import Testing
@testable import Shop

@Test func smallOrderPaysFullPrice() throws {
    #expect(try lineTotal(unitCents: 1000, qty: 3) == 3000)
}

@Test func bulkOrderGetsTenPercentOff() throws {
    #expect(try lineTotal(unitCents: 1000, qty: 10) == 9000)
}
