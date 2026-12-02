package shop

/** One line of an order. */
data class Line(val sku: String, val qty: Int)

/** The unit price of a product. */
fun priceOf(sku: String): Double = if (sku == "A") 9.5 else 20.0

/** Unit price × quantity. */
fun lineTotal(line: Line): Double = priceOf(line.sku) * line.qty
