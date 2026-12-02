// The language matrix's JavaScript program (tests/language_matrix.rs): every
// JavaScript concept the debugger must show, declared before the STOP line;
// what each must look like is concepts.json next to this file.
class Order {
  constructor(id, customer) {
    this.id = id;
    this.customer = customer;
  }
}

function total(items) {
  let sum = 0; // INTO
  for (let i = 0; i < items.length; i++) {
    sum += items[i]; // LOOP
  }
  return sum;
}

function main() {
  const count = 3;
  const price = 12.5;
  const big = 9007199254740993n;
  const vip = true;
  const name = "VIP-7";
  const nothing = null;
  let notSet;
  const items = [10, 20, 30];
  const prices = new Map([["tea", 4]]);
  const roles = new Set(["admin", "dev"]);
  const point = { x: 1, y: 2 };
  const order = new Order(7, "ann");
  const day = new Date(Date.UTC(2026, 11, 1));
  const pattern = /VIP-\d+/g;
  const tag = Symbol("vip");
  const pending = Promise.resolve(42);
  const square = (x) => x * x;
  function* gen() { yield 1; }
  const steps = gen();
  console.log("start"); // STOP
  const t = total(items); // CALL
  console.log(name, t, count, price, big, vip, nothing, notSet, prices, roles, point, order, day, pattern, tag, pending, square(2), steps.next()); // AFTER
}

main();
