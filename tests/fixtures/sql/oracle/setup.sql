-- The SQL suite's Oracle data (tests/sql_suite.rs), recreated before each
-- run: three customers, two orders, a sequence and a trigger. The suite
-- checks these tables are unchanged after every simulated run.
BEGIN
  FOR t IN (SELECT table_name FROM user_tables WHERE table_name IN ('KW_SUITE_ORDER', 'KW_SUITE_CUSTOMER')) LOOP
    EXECUTE IMMEDIATE 'DROP TABLE ' || t.table_name || ' CASCADE CONSTRAINTS';
  END LOOP;
  FOR s IN (SELECT sequence_name FROM user_sequences WHERE sequence_name = 'KW_SUITE_SEQ') LOOP
    EXECUTE IMMEDIATE 'DROP SEQUENCE ' || s.sequence_name;
  END LOOP;
END;
/
CREATE TABLE kw_suite_customer (id NUMBER PRIMARY KEY, name VARCHAR2(20), city VARCHAR2(20), credit NUMBER);
CREATE TABLE kw_suite_order (id NUMBER PRIMARY KEY, customer_id NUMBER, total NUMBER, status VARCHAR2(10));
CREATE SEQUENCE kw_suite_seq START WITH 100;
INSERT INTO kw_suite_customer VALUES (1, 'ann', 'Hanoi', 500);
INSERT INTO kw_suite_customer VALUES (2, 'bob', 'Hue', 50);
INSERT INTO kw_suite_customer VALUES (3, 'cuc', 'Hanoi', 300);
INSERT INTO kw_suite_order VALUES (1, 1, 120, 'NEW');
INSERT INTO kw_suite_order VALUES (2, 3, 80, 'PAID');
COMMIT;
CREATE OR REPLACE TRIGGER kw_suite_order_bi BEFORE INSERT ON kw_suite_order FOR EACH ROW
BEGIN
  IF :NEW.status IS NULL THEN
    :NEW.status := 'NEW';
  END IF;
END;
/
CREATE OR REPLACE PACKAGE kw_suite_log AS
  PROCEDURE note(p_text IN VARCHAR2);
END kw_suite_log;
/
CREATE OR REPLACE PACKAGE BODY kw_suite_log AS
  PROCEDURE note(p_text IN VARCHAR2) IS
  BEGIN
    DBMS_OUTPUT.PUT_LINE('log: ' || p_text);
  END note;
END kw_suite_log;
/
CREATE OR REPLACE PACKAGE kw_suite AS
  TYPE id_list IS TABLE OF NUMBER;
  credit_too_low EXCEPTION;
  g_calls NUMBER := 0;
  PROCEDURE grade(p_score IN NUMBER);
  PROCEDURE case_kind(p_code IN VARCHAR2);
  PROCEDURE loops;
  PROCEDURE cursor_explicit;
  PROCEDURE cursor_for(p_city IN VARCHAR2);
  PROCEDURE cursor_param;
  PROCEDURE ref_cursor;
  PROCEDURE no_row;
  PROCEDURE many_rows;
  PROCEDURE user_exception;
  PROCEDURE app_error(p_credit IN NUMBER);
  PROCEDURE propagation;
  PROCEDURE place_order(p_customer IN NUMBER, p_total IN NUMBER, p_id OUT NUMBER);
  PROCEDURE raise_credit(p_city IN VARCHAR2);
  PROCEDURE delete_and_undo;
  PROCEDURE merge_customer(p_id IN NUMBER, p_name IN VARCHAR2);
  PROCEDURE double_it(p_val IN OUT NUMBER);
  FUNCTION discount(p_total IN NUMBER, p_rate IN NUMBER DEFAULT 0.1) RETURN NUMBER;
  PROCEDURE defaults_and_names;
  PROCEDURE nested;
  PROCEDURE counter;
  PROCEDURE log_call;
  PROCEDURE dynamic_read;
  PROCEDURE dynamic_write;
  PROCEDURE forall_update;
  PROCEDURE builtins;
  PROCEDURE sum_loop;
  PROCEDURE other_package;
  PROCEDURE assoc_iterate;
  PROCEDURE keep_going;
  PROCEDURE exit_outer;
  PROCEDURE null_rules;
  PROCEDURE numbers_and_dates;
  PROCEDURE strings;
  PROCEDURE bulk_limit;
  PROCEDURE records_in_collection;
  FUNCTION name_of(p_id IN NUMBER) RETURN VARCHAR2;
  PROCEDURE function_raises;
  PROCEDURE exception_init;
  PROCEDURE savepoints;
  PROCEDURE early_return(p_flag IN NUMBER);
  FUNCTION factorial(p_n IN NUMBER) RETURN NUMBER;
  PROCEDURE function_in_sql;
END kw_suite;
/
-- For the real runs: the session's DBMS_OUTPUT lines, read with a query.
CREATE OR REPLACE TYPE kw_suite_lines AS TABLE OF VARCHAR2(4000);
/
CREATE OR REPLACE FUNCTION kw_suite_output RETURN kw_suite_lines PIPELINED IS
  v_line   VARCHAR2(4000);
  v_status INTEGER;
BEGIN
  LOOP
    DBMS_OUTPUT.GET_LINE(v_line, v_status);
    EXIT WHEN v_status != 0;
    PIPE ROW(v_line);
  END LOOP;
  RETURN;
END;
/
