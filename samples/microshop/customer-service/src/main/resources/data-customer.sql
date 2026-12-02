INSERT INTO customers (id, name, tier) VALUES (1, 'Alice', 'gold'), (7, 'Bob', 'basic'), (42, 'Carol', 'basic') ON CONFLICT (id) DO NOTHING;
