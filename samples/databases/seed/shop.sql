-- The same small shop schema for every database kernway is tested with.
CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(80) NOT NULL, tier VARCHAR(10) NOT NULL, created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP);
CREATE TABLE products  (sku VARCHAR(20) PRIMARY KEY, name VARCHAR(120) NOT NULL, price_cents INT NOT NULL, stock INT NOT NULL);
CREATE TABLE orders    (id INT PRIMARY KEY, customer_id INT NOT NULL REFERENCES customers(id), total_cents INT NOT NULL, status VARCHAR(20) NOT NULL, created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP);
INSERT INTO customers (id, name, tier) VALUES (1, 'Alice', 'gold'), (2, 'Minh', 'silver'), (3, 'Carol', 'basic'), (7, 'Bob', 'basic');
INSERT INTO products VALUES ('KB-01', 'Mechanical keyboard', 12900, 49), ('MS-02', 'Wireless mouse', 3510, 120), ('MON-27', '27" monitor', 32900, 8);
INSERT INTO orders (id, customer_id, total_cents, status) VALUES (1001, 1, 11610, 'PAID'), (1002, 7, 12900, 'PAYMENT_DECLINED'), (1003, 2, 7020, 'PAID'), (1004, 3, 0, 'NEW');
