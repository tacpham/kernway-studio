INSERT INTO products (sku, name, price_cents, stock) VALUES
  ('KB-01', 'Mechanical keyboard', 12900, 50),
  ('MS-02', 'Wireless mouse', 3900, 200),
  ('MN-27', '27" monitor', 32900, 10)
ON CONFLICT (sku) DO NOTHING;
