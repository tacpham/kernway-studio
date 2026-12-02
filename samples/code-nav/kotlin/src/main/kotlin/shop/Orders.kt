package shop

/** The total of an order: the sum of its lines. */
fun orderTotal(lines: List<Line>): Double = lines.sumOf { lineTotal(it) }

fun main() {
    val lines = listOf(Line("A", 2), Line("B", 1))
    println("order total: ${orderTotal(lines)}")
}
