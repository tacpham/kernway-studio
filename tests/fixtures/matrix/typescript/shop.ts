// The language matrix's TypeScript program that has to be compiled
// (tests/language_matrix.rs): TypeScript's own constructs that Node cannot
// strip — enums, parameter properties, namespaces, decorators-free classes —
// and what each must look like while debugging (concepts.json next to it).
enum Status {
  New,
  Paid,
}

enum Currency {
  Vnd = "VND",
  Usd = "USD",
}

class Order {
  constructor(public id: number, public customer: string, private note = "gift") {}
}

namespace Pricing {
  export const vat = 0.1;
  export function withVat(n: number): number {
    return n * (1 + vat);
  }
}

abstract class Shape {
  abstract area(): number;
}

class Square extends Shape {
  constructor(readonly side: number) {
    super();
  }
  area(): number {
    return this.side * this.side;
  }
}

function total(items: number[]): number {
  let sum = 0; // INTO
  for (let i = 0; i < items.length; i++) {
    sum += items[i]; // LOOP
  }
  return sum;
}

function main(): void {
  const count: number = 3;
  const name: string = "VIP-7";
  const items: number[] = [10, 20, 30];
  const status: Status = Status.Paid;
  const currency: Currency = Currency.Vnd;
  const order = new Order(7, "ann");
  const gross: number = Pricing.withVat(100);
  const square = new Square(3);
  const prices = new Map<string, number>([["tea", 4]]);
  console.log("start"); // STOP
  const t = total(items); // CALL
  console.log(name, t, count, status, currency, order, gross, square.area(), prices); // AFTER
}

main();
