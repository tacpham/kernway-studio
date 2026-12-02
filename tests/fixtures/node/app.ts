interface Line { qty: number; unitCents: number }

function lineTotal(l: Line): number {
  const total = l.qty * l.unitCents;
  return total;
}

console.log("total", lineTotal({ qty: 3, unitCents: 20 }));
