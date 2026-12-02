from shop.pricing import Line, line_total


def order_total(lines: list[Line]) -> float:
    """The total of an order: the sum of its lines."""
    return sum(line_total(l) for l in lines)


if __name__ == "__main__":
    print(order_total([Line("A", 2), Line("B", 1)]))
