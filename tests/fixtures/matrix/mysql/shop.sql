-- The language matrix's MySQL program (tests/language_matrix.rs): MySQL's
-- own concepts in a stored procedure, set before the STOP line; what each
-- must look like is concepts.json next to this file.
CREATE TABLE IF NOT EXISTS kw_matrix_customer (id INT PRIMARY KEY, name VARCHAR(20), city VARCHAR(20));
DELETE FROM kw_matrix_customer;
INSERT INTO kw_matrix_customer (id, name, city) VALUES (1, 'ann', 'Hanoi'), (2, 'bob', 'Hue');
DROP FUNCTION IF EXISTS kw_matrix_total;
DROP PROCEDURE IF EXISTS kw_matrix_run;
DELIMITER //
CREATE FUNCTION kw_matrix_total(p_n INT) RETURNS INT DETERMINISTIC
BEGIN
  DECLARE v_sum INT DEFAULT 0; -- INTO
  DECLARE i INT DEFAULT 1;
  WHILE i <= p_n DO
    SET v_sum = v_sum + i * 10; -- LOOP
    SET i = i + 1;
  END WHILE;
  RETURN v_sum;
END //
CREATE PROCEDURE kw_matrix_run(IN p_env VARCHAR(10), OUT p_result INT)
BEGIN
  DECLARE v_count INT DEFAULT 3;
  DECLARE v_price DECIMAL(6, 2) DEFAULT 12.5;
  DECLARE v_name VARCHAR(20) DEFAULT 'VIP-7';
  DECLARE v_none VARCHAR(20);
  DECLARE v_vip BOOLEAN DEFAULT TRUE;
  DECLARE v_day DATE DEFAULT '2026-12-01';
  DECLARE v_city VARCHAR(20);
  DECLARE v_rows INT;
  DECLARE v_doc JSON DEFAULT '{"tea": 4}';
  DECLARE t INT;
  SELECT city INTO v_city FROM kw_matrix_customer WHERE id = 1;
  SELECT COUNT(*) INTO v_rows FROM kw_matrix_customer;
  SET @greeting = CONCAT('hi ', v_name);
  SELECT 'start'; -- STOP
  SET t = kw_matrix_total(3); -- CALL
  SET p_result = t; -- AFTER
  SELECT v_name, t, p_env;
END //
DELIMITER ;
