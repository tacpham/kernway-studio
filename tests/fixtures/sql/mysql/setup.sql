-- The SQL suite's MySQL data (tests/sql_suite.rs), recreated before each
-- run: three customers, two orders and a trigger. The suite checks these
-- tables are unchanged after every simulated run.
DROP TABLE IF EXISTS kw_suite_order;
DROP TABLE IF EXISTS kw_suite_customer;
CREATE TABLE kw_suite_customer (id INT PRIMARY KEY, name VARCHAR(20), city VARCHAR(20), credit INT);
CREATE TABLE kw_suite_order (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, total DECIMAL(10, 2), status VARCHAR(10));
INSERT INTO kw_suite_customer VALUES (1, 'ann', 'Hanoi', 500), (2, 'bob', 'Hue', 50), (3, 'cuc', 'Hanoi', 300);
INSERT INTO kw_suite_order (id, customer_id, total, status) VALUES (1, 1, 120, 'NEW'), (2, 3, 80, 'PAID');
DELIMITER //
CREATE TRIGGER kw_suite_order_bi BEFORE INSERT ON kw_suite_order FOR EACH ROW
BEGIN
  SET NEW.status = IFNULL(NEW.status, 'NEW');
END //
DELIMITER ;
