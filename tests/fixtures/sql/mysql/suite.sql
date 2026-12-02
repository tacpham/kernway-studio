-- The SQL suite's MySQL routines (tests/sql_suite.rs): one per behaviour of
-- the language; cases.json says what each run must return, write
-- (simulated) and raise.
DROP PROCEDURE IF EXISTS kw_grade;
DROP PROCEDURE IF EXISTS kw_case_kind;
DROP PROCEDURE IF EXISTS kw_loops;
DROP PROCEDURE IF EXISTS kw_leave_outer;
DROP PROCEDURE IF EXISTS kw_scopes;
DROP PROCEDURE IF EXISTS kw_cursor;
DROP PROCEDURE IF EXISTS kw_no_row;
DROP PROCEDURE IF EXISTS kw_many_rows;
DROP PROCEDURE IF EXISTS kw_app_error;
DROP PROCEDURE IF EXISTS kw_exit_handler;
DROP PROCEDURE IF EXISTS kw_continue_handler;
DROP PROCEDURE IF EXISTS kw_place_order;
DROP PROCEDURE IF EXISTS kw_raise_credit;
DROP PROCEDURE IF EXISTS kw_delete_undo;
DROP PROCEDURE IF EXISTS kw_upsert;
DROP PROCEDURE IF EXISTS kw_double_it;
DROP PROCEDURE IF EXISTS kw_count_city;
DROP FUNCTION IF EXISTS kw_discount;
DROP PROCEDURE IF EXISTS kw_use_discount;
DROP PROCEDURE IF EXISTS kw_dynamic;
DROP PROCEDURE IF EXISTS kw_builtins;
DROP PROCEDURE IF EXISTS kw_session;
DROP PROCEDURE IF EXISTS kw_json;
DROP PROCEDURE IF EXISTS kw_sum_loop;
DROP PROCEDURE IF EXISTS kw_compare;
DROP PROCEDURE IF EXISTS kw_multi_into;
DROP PROCEDURE IF EXISTS kw_leave_block;
DROP PROCEDURE IF EXISTS kw_named_condition;
DROP PROCEDURE IF EXISTS kw_diagnostics;
DROP PROCEDURE IF EXISTS kw_resignal;
DROP PROCEDURE IF EXISTS kw_insert_select;
DROP PROCEDURE IF EXISTS kw_update_join;
DELIMITER //
CREATE PROCEDURE kw_grade(IN p_score INT)
BEGIN
  IF p_score >= 90 THEN
    SELECT 'A' AS r;
  ELSEIF p_score >= 80 THEN
    SELECT 'B' AS r;
  ELSE
    SELECT 'C' AS r;
  END IF;
END //
CREATE PROCEDURE kw_case_kind(IN p_code CHAR(1))
BEGIN
  SELECT CASE p_code WHEN 'T' THEN 'tea' WHEN 'C' THEN 'coffee' ELSE 'other' END AS r;
  CASE p_code
    WHEN 'T' THEN
      SELECT 'hot' AS r;
    WHEN 'C' THEN
      SELECT 'strong' AS r;
  END CASE;
END //
CREATE PROCEDURE kw_loops()
BEGIN
  DECLARE v_i INT DEFAULT 0;
  DECLARE v_out VARCHAR(100) DEFAULT '';
  l1: LOOP
    SET v_i = v_i + 1;
    IF v_i > 3 THEN
      LEAVE l1;
    END IF;
    SET v_out = CONCAT(v_out, v_i);
  END LOOP l1;
  SELECT CONCAT('loop ', v_out) AS r;
  SET v_out = '';
  WHILE v_i > 0 DO
    SET v_i = v_i - 2;
    SET v_out = CONCAT(v_out, v_i, ';');
  END WHILE;
  SELECT CONCAT('while ', v_out) AS r;
  SET v_out = '';
  SET v_i = 5;
  REPEAT
    SET v_i = v_i - 1;
    SET v_out = CONCAT(v_out, v_i);
  UNTIL v_i <= 2 END REPEAT;
  SELECT CONCAT('repeat ', v_out) AS r;
  SET v_out = '';
  w2: WHILE v_i < 6 DO
    SET v_i = v_i + 1;
    IF MOD(v_i, 2) = 0 THEN
      ITERATE w2;
    END IF;
    SET v_out = CONCAT(v_out, v_i);
  END WHILE w2;
  SELECT CONCAT('iterate ', v_out) AS r;
END //
CREATE PROCEDURE kw_leave_outer()
BEGIN
  DECLARE i INT DEFAULT 0;
  DECLARE j INT;
  DECLARE v_out VARCHAR(50) DEFAULT '';
  outer_loop: WHILE i < 3 DO
    SET i = i + 1;
    SET j = 0;
    inner_loop: WHILE j < 3 DO
      SET j = j + 1;
      IF i = 2 AND j = 2 THEN
        LEAVE outer_loop;
      END IF;
      SET v_out = CONCAT(v_out, i, j, ' ');
    END WHILE inner_loop;
  END WHILE outer_loop;
  SELECT TRIM(v_out) AS r;
END //
CREATE PROCEDURE kw_scopes()
BEGIN
  DECLARE v_x INT DEFAULT 1;
  BEGIN
    DECLARE v_x INT DEFAULT 2;
    SELECT v_x AS r;
  END;
  SELECT v_x AS r;
END //
CREATE PROCEDURE kw_cursor()
BEGIN
  DECLARE v_done INT DEFAULT 0;
  DECLARE v_name VARCHAR(20);
  DECLARE v_out VARCHAR(100) DEFAULT '';
  DECLARE c CURSOR FOR SELECT name FROM kw_suite_customer ORDER BY id;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET v_done = 1;
  OPEN c;
  read_loop: LOOP
    FETCH c INTO v_name;
    IF v_done = 1 THEN
      LEAVE read_loop;
    END IF;
    SET v_out = CONCAT(v_out, v_name, ' ');
  END LOOP;
  CLOSE c;
  SELECT TRIM(v_out) AS r;
END //
CREATE PROCEDURE kw_no_row()
BEGIN
  DECLARE v_name VARCHAR(20) DEFAULT 'none';
  SELECT name INTO v_name FROM kw_suite_customer WHERE id = 99;
  SELECT v_name AS r;
END //
CREATE PROCEDURE kw_many_rows()
BEGIN
  DECLARE v_name VARCHAR(20);
  SELECT name INTO v_name FROM kw_suite_customer WHERE city = 'Hanoi';
  SELECT v_name AS r;
END //
CREATE PROCEDURE kw_app_error(IN p_credit INT)
BEGIN
  IF p_credit < 100 THEN
    SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'credit too low';
  END IF;
  SELECT 'ok' AS r;
END //
CREATE PROCEDURE kw_exit_handler()
BEGIN
  DECLARE EXIT HANDLER FOR SQLSTATE '45000'
    SELECT 'handled' AS r;
  SELECT 'before' AS r;
  SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'boom';
  SELECT 'after' AS r;
END //
CREATE PROCEDURE kw_continue_handler()
BEGIN
  DECLARE v_err INT DEFAULT 0;
  DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET v_err = v_err + 1;
  SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'first';
  SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'second';
  SELECT CONCAT('errors ', v_err) AS r;
END //
CREATE PROCEDURE kw_place_order(IN p_customer INT, IN p_total DECIMAL(10, 2))
BEGIN
  INSERT INTO kw_suite_order (customer_id, total) VALUES (p_customer, p_total);
  SELECT ROW_COUNT() AS r;
END //
CREATE PROCEDURE kw_raise_credit(IN p_city VARCHAR(20))
BEGIN
  UPDATE kw_suite_customer SET credit = credit + 10 WHERE city = p_city;
  SELECT ROW_COUNT() AS r;
END //
CREATE PROCEDURE kw_delete_undo()
BEGIN
  START TRANSACTION;
  DELETE FROM kw_suite_order WHERE status = 'NEW';
  SELECT ROW_COUNT() AS r;
  ROLLBACK;
END //
CREATE PROCEDURE kw_upsert()
BEGIN
  INSERT INTO kw_suite_customer (id, name, city, credit) VALUES (2, 'bao', 'Hue', 0)
    ON DUPLICATE KEY UPDATE name = VALUES(name);
  SELECT 'upserted' AS r;
END //
CREATE PROCEDURE kw_double_it(INOUT p_val INT)
BEGIN
  SET p_val = p_val * 2;
END //
CREATE PROCEDURE kw_count_city(IN p_city VARCHAR(20), OUT p_n INT)
BEGIN
  SELECT COUNT(*) INTO p_n FROM kw_suite_customer WHERE city = p_city;
END //
CREATE FUNCTION kw_discount(p_total DECIMAL(10, 2)) RETURNS DECIMAL(10, 2) DETERMINISTIC
BEGIN
  RETURN p_total * 0.1;
END //
CREATE PROCEDURE kw_use_discount()
BEGIN
  DECLARE v_d DECIMAL(10, 2);
  SET v_d = kw_discount(100);
  SELECT v_d AS r;
END //
CREATE PROCEDURE kw_dynamic()
BEGIN
  SET @kw_city = 'Hanoi';
  SET @kw_q = 'SELECT COUNT(*) INTO @kw_n FROM kw_suite_customer WHERE city = ?';
  PREPARE stmt FROM @kw_q;
  EXECUTE stmt USING @kw_city;
  DEALLOCATE PREPARE stmt;
  SELECT @kw_n AS r;
END //
CREATE PROCEDURE kw_builtins()
BEGIN
  DECLARE v_a VARCHAR(20);
  DECLARE v_b VARCHAR(20);
  DECLARE v_c VARCHAR(20);
  DECLARE v_d VARCHAR(20);
  DECLARE v_e VARCHAR(20);
  DECLARE v_f VARCHAR(20);
  DECLARE v_g VARCHAR(20);
  DECLARE v_h VARCHAR(20);
  SET v_a = IFNULL(NULL, 'none');
  SET v_b = CONCAT('kern', 'way');
  SET v_c = CONCAT_WS('-', 'a', 'b');
  SET v_d = SUBSTRING('kernway', 1, 4);
  SET v_e = CONCAT(UPPER('vip'), CHAR_LENGTH('VIP-7'));
  SET v_f = CONCAT('a', NULL);
  SET v_g = 7 / 2;
  SET v_h = 7 DIV 2;
  SELECT v_a AS a, v_b AS b, v_c AS c, v_d AS d, v_e AS e, v_f AS f, v_g AS g, v_h AS h;
END //
CREATE PROCEDURE kw_session()
BEGIN
  SET @kw_total = 0;
  SET @kw_total = @kw_total + 5;
  SELECT @kw_total AS r;
END //
CREATE PROCEDURE kw_json()
BEGIN
  DECLARE v_doc JSON DEFAULT '{"tea": 4, "cake": [1, 2]}';
  SELECT JSON_EXTRACT(v_doc, '$.tea') AS a, JSON_LENGTH(v_doc, '$.cake') AS b;
END //
CREATE PROCEDURE kw_sum_loop()
BEGIN
  DECLARE v_sum INT DEFAULT 0;
  DECLARE i INT DEFAULT 1;
  WHILE i <= 3 DO
    SET v_sum = v_sum + i * 10; -- @SUM_LINE
    SET i = i + 1;
  END WHILE;
  SELECT v_sum AS r;
END //
CREATE PROCEDURE kw_compare()
BEGIN
  DECLARE v_a VARCHAR(20);
  DECLARE v_b VARCHAR(20);
  IF 'abc' = 'ABC' THEN
    SET v_a = 'equal';
  ELSE
    SET v_a = 'different';
  END IF;
  SET v_b = CONCAT_WS('-', 'a', NULL, 'b');
  SELECT v_a AS a, v_b AS b, DATE_ADD('2026-12-01', INTERVAL 30 DAY) AS c;
END //
CREATE PROCEDURE kw_multi_into()
BEGIN
  DECLARE v_name VARCHAR(20);
  DECLARE v_city VARCHAR(20);
  SELECT name, city INTO v_name, v_city FROM kw_suite_customer WHERE id = 3;
  SELECT CONCAT(v_name, '@', v_city) AS r;
END //
CREATE PROCEDURE kw_leave_block(IN p_stop INT)
body: BEGIN
  SELECT 'start' AS r;
  IF p_stop = 1 THEN
    LEAVE body;
  END IF;
  SELECT 'end' AS r;
END //
CREATE PROCEDURE kw_named_condition()
BEGIN
  DECLARE low_credit CONDITION FOR SQLSTATE '45001';
  DECLARE EXIT HANDLER FOR low_credit
    SELECT 'low credit handled' AS r;
  SIGNAL low_credit SET MESSAGE_TEXT = 'low';
END //
CREATE PROCEDURE kw_diagnostics()
BEGIN
  DECLARE v_msg VARCHAR(100);
  DECLARE EXIT HANDLER FOR SQLEXCEPTION
  BEGIN
    GET DIAGNOSTICS CONDITION 1 v_msg = MESSAGE_TEXT;
    SELECT CONCAT('caught: ', v_msg) AS r;
  END;
  SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'stock is empty';
END //
CREATE PROCEDURE kw_resignal()
BEGIN
  DECLARE EXIT HANDLER FOR SQLEXCEPTION
  BEGIN
    SELECT 'cleanup' AS r;
    RESIGNAL;
  END;
  SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'fatal';
END //
CREATE PROCEDURE kw_insert_select()
BEGIN
  INSERT INTO kw_suite_order (customer_id, total, status)
    SELECT id, 10, 'NEW' FROM kw_suite_customer WHERE city = 'Hanoi';
  SELECT ROW_COUNT() AS r;
END //
CREATE PROCEDURE kw_update_join()
BEGIN
  UPDATE kw_suite_order o JOIN kw_suite_customer c ON c.id = o.customer_id
    SET o.status = 'VIP' WHERE c.credit >= 300;
  SELECT ROW_COUNT() AS r;
END //
DELIMITER ;
