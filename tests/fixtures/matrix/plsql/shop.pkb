-- The language matrix's PL/SQL program (tests/language_matrix.rs): every
-- PL/SQL concept the simulator must show, set before the STOP line; what
-- each must look like is concepts.json next to this file.
CREATE OR REPLACE PACKAGE BODY kw_matrix_pkg AS
  FUNCTION total(p_items num_list) RETURN NUMBER IS
    v_sum NUMBER := 0; -- INTO
  BEGIN
    FOR i IN 1 .. p_items.COUNT LOOP
      v_sum := v_sum + p_items(i); -- LOOP
    END LOOP;
    RETURN v_sum;
  END total;

  PROCEDURE run(p_env IN VARCHAR2, p_result OUT NUMBER) IS
    v_count  NUMBER := 3;
    v_price  NUMBER(6, 2) := 12.5;
    v_name   VARCHAR2(20) := 'VIP-7';
    v_none   VARCHAR2(20);
    v_vip    BOOLEAN := TRUE;
    v_day    DATE := DATE '2026-12-01';
    v_items  num_list := num_list(10, 20, 30);
    v_sizes  size_arr := size_arr('S', 'M', 'L');
    v_prices price_map;
    v_order  order_rec;
    v_cust   kw_matrix_customer%ROWTYPE;
    v_city   kw_matrix_customer.city%TYPE;
    v_rows   NUMBER;
    v_names  num_list;
    t        NUMBER;
  BEGIN
    v_prices('tea') := 4;
    v_order.id := 7;
    v_order.customer := 'ann';
    SELECT * INTO v_cust FROM kw_matrix_customer WHERE id = 1;
    v_city := v_cust.city;
    SELECT COUNT(*) INTO v_rows FROM kw_matrix_customer;
    SELECT id BULK COLLECT INTO v_names FROM kw_matrix_customer ORDER BY id;
    DBMS_OUTPUT.PUT_LINE('start'); -- STOP
    t := total(v_items); -- CALL
    p_result := t; -- AFTER
    DBMS_OUTPUT.PUT_LINE(v_name || ' ' || t || ' ' || p_env);
  END run;
END kw_matrix_pkg;
/
