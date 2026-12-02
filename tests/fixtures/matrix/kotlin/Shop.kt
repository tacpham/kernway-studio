// The language matrix's Kotlin program (tests/language_matrix.rs): every
// Kotlin concept the debugger must show, declared before the STOP line; what
// each must look like is concepts.json next to this file.

data class Order(val id: Int, val customer: String)

enum class Status { NEW, PAID }

sealed class Payment {
    data class Card(val last4: String) : Payment()
    object Cash : Payment()
}

object Config {
    val currency = "VND"
}

fun total(items: List<Int>): Int {
    var sum = 0 // INTO
    for (i in items.indices) {
        sum += items[i] // LOOP
    }
    return sum
}

fun main() {
    val count = 3
    val price = 12.5
    val vip = true
    val name = "VIP-7"
    val nickname: String? = null
    val items = mutableListOf(10, 20, 30)
    val readOnly = listOf("a", "b")
    val roles = setOf("admin", "dev")
    val prices = hashMapOf("tea" to 4)
    val nums = intArrayOf(4, 5, 6)
    val order = Order(7, "ann")
    val status = Status.PAID
    val payment: Payment = Payment.Card("4242")
    val cash: Payment = Payment.Cash
    val pair = "tea" to 4
    val range = 1..5
    val currency = Config.currency
    val square = { x: Int -> x * x }
    println("start") // STOP
    val t = total(items) // CALL
    println("$name $t $count $price $vip $nickname $readOnly $roles $prices ${nums.size} $order $status $payment $cash $pair $range $currency ${square(2)}") // AFTER
}
