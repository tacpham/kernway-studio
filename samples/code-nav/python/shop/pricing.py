from dataclasses import dataclass


@dataclass
class Line:
    """One line of an order."""
    sku: str
    qty: int


def price_of(sku: str) -> float:
    """The unit price of a product."""
    return 9.5 if sku == "A" else 20.0


def line_total(line: Line) -> float:
    """Unit price x quantity."""
    return price_of(line.sku) * line.qty
