// The language matrix's TypeScript program, types only (Node runs it as is):
// TypeScript's own concepts the debugger must show; what each must look like
// is concepts.json next to this file.
interface Customer {
  id: number;
  name: string;
  email?: string;
}

class Order {
  id: number;
  customer: string;
  constructor(id: number, customer: string) {
    this.id = id;
    this.customer = customer;
  }
}

type Shape = { kind: "circle"; r: number } | { kind: "square"; side: number };

class Box<T> {
  value: T;
  constructor(value: T) {
    this.value = value;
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
  const customer: Customer = { id: 7, name: "ann" };
  const pair: [string, number] = ["tea", 4];
  const shape: Shape = { kind: "circle", r: 2 };
  const sizes = ["S", "M", "L"] as const;
  const boxed = new Box<string>("gift");
  const maybe: string | undefined = undefined;
  const prices: Record<string, number> = { tea: 4 };
  const order = new Order(7, "ann");
  console.log("start"); // STOP
  const t = total(items); // CALL
  console.log(name, t, count, customer, pair, shape, sizes, boxed, maybe, prices, order); // AFTER
}

main();
