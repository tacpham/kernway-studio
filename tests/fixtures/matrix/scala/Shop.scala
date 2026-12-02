// The language matrix's Scala program (tests/language_matrix.rs): every
// Scala concept the debugger must show, declared before the STOP line; what
// each must look like is concepts.json next to this file.
import scala.collection.mutable.ArrayBuffer

case class Order(id: Int, customer: String)

enum Status:
  case NEW, PAID

sealed trait Payment
case class Card(last4: String) extends Payment
case object Cash extends Payment

object Config:
  val currency = "VND"

object Shop:
  def total(items: ArrayBuffer[Int]): Int =
    var sum = 0 // INTO
    for i <- items.indices do
      sum += items(i) // LOOP
    sum

  def main(args: Array[String]): Unit =
    val count = 3
    val price = 12.5
    val vip = true
    val name = "VIP-7"
    val nickname: Option[String] = None
    val coupon: Option[String] = Some("TET")
    val items = ArrayBuffer(10, 20, 30)
    val readOnly = List("a", "b")
    val roles = Set("admin", "dev")
    val prices = Map("tea" -> 4)
    val nums = Array(4, 5, 6)
    val order = Order(7, "ann")
    val status = Status.PAID
    val payment: Payment = Card("4242")
    val cash: Payment = Cash
    val pair = ("tea", 4)
    val range = 1 to 5
    val currency = Config.currency
    val square = (x: Int) => x * x
    println("start") // STOP
    val t = total(items) // CALL
    println(s"$name $t $count $price $vip $nickname $coupon $readOnly $roles $prices ${nums.length} $order $status $payment $cash $pair $range $currency ${square(2)}") // AFTER
