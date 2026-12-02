// The language matrix's Groovy program (tests/language_matrix.rs): every
// Groovy concept the debugger must show, declared before the STOP line; what
// each must look like is concepts.json next to this file.

class Order {
    int id
    String customer
    String toString() { "Order($id, $customer)" }
}

enum Status { NEW, PAID }

int total(List<Integer> items) {
    int sum = 0 // INTO
    for (int i = 0; i < items.size(); i++) {
        sum += items[i] // LOOP
    }
    return sum
}

int count = 3
double price = 12.5
boolean vip = true
String name = "VIP-7"
String nickname = null
def items = [10, 20, 30]
def roles = ["admin", "dev"] as Set
def prices = [tea: 4]
int[] nums = [4, 5, 6]
def order = new Order(id: 7, customer: "ann")
def status = Status.PAID
def range = 1..5
def greeting = "Hi ${name}"
def square = { int x -> x * x }
println "start" // STOP
int t = total(items) // CALL
println "$name $t $count $price $vip $nickname $roles $prices ${nums.length} $order $status $range $greeting ${square(2)}" // AFTER
