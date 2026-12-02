-- kernway studio sample: stored routines for the MySQL simulator.
-- Tables are prefixed shop_ so the sample can live in any database.

DROP PROCEDURE IF EXISTS ship_order;
DROP FUNCTION IF EXISTS order_total;
DROP TABLE IF EXISTS shop_order_lines;
DROP TABLE IF EXISTS shop_orders;
DROP TABLE IF EXISTS shop_stock;

CREATE TABLE shop_orders (id INT PRIMARY KEY, customer VARCHAR(50), status VARCHAR(20) NOT NULL DEFAULT 'NEW');
CREATE TABLE shop_order_lines (order_id INT, product_id INT, qty INT, price DECIMAL(10,2));
CREATE TABLE shop_stock (product_id INT PRIMARY KEY, qty INT NOT NULL);
INSERT INTO shop_orders VALUES (1, 'Lan', 'NEW'), (2, 'Minh', 'SHIPPED'), (3, 'Tuan', 'NEW');
INSERT INTO shop_order_lines VALUES (1, 10, 2, 18.50), (1, 12, 3, 4.25), (2, 11, 1, 79.00), (3, 11, 2, 79.00);
INSERT INTO shop_stock VALUES (10, 40), (11, 1), (12, 200);

DELIMITER $$

CREATE FUNCTION order_total(p_order INT) RETURNS DECIMAL(12,2)
READS SQL DATA
BEGIN
  DECLARE v_total DECIMAL(12,2);
  SELECT COALESCE(SUM(qty * price), 0) INTO v_total FROM shop_order_lines WHERE order_id = p_order;
  RETURN v_total;
END$$

CREATE PROCEDURE ship_order(IN p_order INT, OUT p_shipped INT)
BEGIN
  DECLARE done INT DEFAULT FALSE;
  DECLARE v_status VARCHAR(20);
  DECLARE v_product, v_qty, v_left INT;
  DECLARE cur CURSOR FOR SELECT product_id, qty FROM shop_order_lines WHERE order_id = p_order ORDER BY product_id;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = TRUE;

  SELECT status INTO v_status FROM shop_orders WHERE id = p_order;
  IF v_status IS NULL THEN
    SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'no such order';
  ELSEIF v_status <> 'NEW' THEN
    SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'order already shipped';
  END IF;

  SET p_shipped = 0;
  OPEN cur;
  read_loop: LOOP
    FETCH cur INTO v_product, v_qty;
    IF done THEN
      LEAVE read_loop;
    END IF;
    SELECT qty INTO v_left FROM shop_stock WHERE product_id = v_product;
    IF v_left < v_qty THEN
      SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'not enough stock';
    END IF;
    UPDATE shop_stock SET qty = qty - v_qty WHERE product_id = v_product;
    SET p_shipped = p_shipped + 1;
  END LOOP read_loop;
  CLOSE cur;

  UPDATE shop_orders SET status = 'SHIPPED' WHERE id = p_order;
  SELECT CONCAT('order ', p_order, ' shipped, total ', order_total(p_order)) AS message;
END$$

DELIMITER ;
