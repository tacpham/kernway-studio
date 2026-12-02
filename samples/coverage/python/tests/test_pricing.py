import unittest

from shop.pricing import line_total


class PricingTest(unittest.TestCase):
    def test_small_order_pays_full_price(self):
        self.assertEqual(line_total(1000, 3), 3000)

    def test_bulk_order_gets_ten_percent_off(self):
        self.assertEqual(line_total(1000, 10), 9000)
