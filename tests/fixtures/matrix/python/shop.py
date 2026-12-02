"""The language matrix's Python program (tests/language_matrix.rs): every
Python concept the debugger must show, declared before the STOP line; what
each must look like is concepts.json next to this file."""
from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from enum import Enum
from collections import namedtuple, defaultdict


@dataclass
class Order:
    id: int
    customer: str


class Status(Enum):
    NEW = 1
    PAID = 2


class Address:
    def __init__(self):
        self.city = "Hanoi"
        self.zip = 10000


Point = namedtuple("Point", "x y")


def total(items):
    s = 0  # INTO
    for i in range(len(items)):
        s += items[i]  # LOOP
    return s


def main():
    count = 3
    price = 12.5
    vip = True
    name = "VIP-7"
    nothing = None
    items = [10, 20, 30]
    nums = (4, 5, 6)
    prices = {"tea": 4}
    roles = {"admin", "dev"}
    order = Order(7, "ann")
    status = Status.PAID
    home = Address()
    point = Point(1, 2)
    tally = defaultdict(int, {"a": 2})
    amount = Decimal("19.99")
    day = date(2026, 12, 1)
    raw = b"hi"
    squares = (x * x for x in range(3))
    square = lambda x: x * x
    print("start")  # STOP
    t = total(items)  # CALL
    print(name, t, count, price, vip, nothing, nums, prices, roles, order, status, home.city, point, tally, amount, day, raw, list(squares), square(2))  # AFTER


main()
