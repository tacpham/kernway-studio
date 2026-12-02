-- The language matrix's PL/SQL setup (tests/language_matrix.rs): a table to
-- read a %ROWTYPE from, and the package's specification with PL/SQL's own
-- types. Installed before each run; the body is shop.pkb.
BEGIN
  EXECUTE IMMEDIATE 'CREATE TABLE kw_matrix_customer (id NUMBER PRIMARY KEY, name VARCHAR2(20), city VARCHAR2(20))';
EXCEPTION WHEN OTHERS THEN
  IF SQLCODE != -955 THEN RAISE; END IF;
END;
/
DELETE FROM kw_matrix_customer;
INSERT INTO kw_matrix_customer (id, name, city) VALUES (1, 'ann', 'Hanoi');
INSERT INTO kw_matrix_customer (id, name, city) VALUES (2, 'bob', 'Hue');
COMMIT;
CREATE OR REPLACE PACKAGE kw_matrix_pkg AS
  TYPE num_list IS TABLE OF NUMBER;
  TYPE size_arr IS VARRAY(3) OF VARCHAR2(1);
  TYPE price_map IS TABLE OF NUMBER INDEX BY VARCHAR2(20);
  TYPE order_rec IS RECORD (id NUMBER, customer VARCHAR2(20));
  FUNCTION total(p_items num_list) RETURN NUMBER;
  PROCEDURE run(p_env IN VARCHAR2, p_result OUT NUMBER);
END kw_matrix_pkg;
/
