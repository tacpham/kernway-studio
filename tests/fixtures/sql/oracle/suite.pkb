-- The SQL suite's PL/SQL package (tests/sql_suite.rs): one procedure per
-- behaviour of the language; cases.json says what each run must print,
-- return, write (simulated) and raise.
CREATE OR REPLACE PACKAGE BODY kw_suite AS
  g_ready VARCHAR2(10);

  PROCEDURE grade(p_score IN NUMBER) IS
  BEGIN
    IF p_score >= 90 THEN
      DBMS_OUTPUT.PUT_LINE('A');
    ELSIF p_score >= 80 THEN
      DBMS_OUTPUT.PUT_LINE('B');
    ELSE
      DBMS_OUTPUT.PUT_LINE('C');
    END IF;
  END grade;

  PROCEDURE case_kind(p_code IN VARCHAR2) IS
    v_kind VARCHAR2(20);
  BEGIN
    v_kind := CASE p_code WHEN 'T' THEN 'tea' WHEN 'C' THEN 'coffee' ELSE 'other' END;
    DBMS_OUTPUT.PUT_LINE(v_kind);
    CASE
      WHEN p_code = 'T' THEN
        DBMS_OUTPUT.PUT_LINE('hot');
      WHEN p_code = 'C' THEN
        DBMS_OUTPUT.PUT_LINE('strong');
    END CASE;
  END case_kind;

  PROCEDURE loops IS
    v_i   NUMBER := 0;
    v_out VARCHAR2(100);
  BEGIN
    LOOP
      v_i := v_i + 1;
      EXIT WHEN v_i > 3;
      v_out := v_out || v_i;
    END LOOP;
    DBMS_OUTPUT.PUT_LINE('loop ' || v_out);
    v_out := NULL;
    WHILE v_i > 0 LOOP
      v_i := v_i - 2;
      v_out := v_out || v_i || ',';
    END LOOP;
    DBMS_OUTPUT.PUT_LINE('while ' || v_out);
    v_out := NULL;
    FOR i IN REVERSE 1 .. 4 LOOP
      CONTINUE WHEN MOD(i, 2) = 0;
      v_out := v_out || i;
    END LOOP;
    DBMS_OUTPUT.PUT_LINE('for ' || v_out);
  END loops;

  PROCEDURE cursor_explicit IS
    CURSOR c IS SELECT name FROM kw_suite_customer ORDER BY id;
    v_name kw_suite_customer.name%TYPE;
  BEGIN
    OPEN c;
    LOOP
      FETCH c INTO v_name;
      EXIT WHEN c%NOTFOUND;
      DBMS_OUTPUT.PUT_LINE(c%ROWCOUNT || ' ' || v_name);
    END LOOP;
    DBMS_OUTPUT.PUT_LINE('fetched ' || c%ROWCOUNT);
    CLOSE c;
  END cursor_explicit;

  PROCEDURE cursor_for(p_city IN VARCHAR2) IS
  BEGIN
    FOR r IN (SELECT name, credit FROM kw_suite_customer WHERE city = p_city ORDER BY id) LOOP
      DBMS_OUTPUT.PUT_LINE(r.name || ' ' || r.credit);
    END LOOP;
  END cursor_for;

  PROCEDURE cursor_param IS
    CURSOR c(p_min NUMBER) IS SELECT name FROM kw_suite_customer WHERE credit >= p_min ORDER BY credit DESC;
  BEGIN
    FOR r IN c(300) LOOP
      DBMS_OUTPUT.PUT_LINE(r.name);
    END LOOP;
  END cursor_param;

  PROCEDURE ref_cursor IS
    rc     SYS_REFCURSOR;
    v_name VARCHAR2(20);
  BEGIN
    OPEN rc FOR SELECT name FROM kw_suite_customer WHERE city = 'Hue';
    FETCH rc INTO v_name;
    CLOSE rc;
    DBMS_OUTPUT.PUT_LINE(v_name);
  END ref_cursor;

  PROCEDURE no_row IS
    v_name VARCHAR2(20);
  BEGIN
    SELECT name INTO v_name FROM kw_suite_customer WHERE id = 99;
    DBMS_OUTPUT.PUT_LINE('found');
  EXCEPTION
    WHEN NO_DATA_FOUND THEN
      DBMS_OUTPUT.PUT_LINE('none');
  END no_row;

  PROCEDURE many_rows IS
    v_name VARCHAR2(20);
  BEGIN
    SELECT name INTO v_name FROM kw_suite_customer WHERE city = 'Hanoi';
    DBMS_OUTPUT.PUT_LINE('one');
  EXCEPTION
    WHEN TOO_MANY_ROWS THEN
      DBMS_OUTPUT.PUT_LINE('many');
  END many_rows;

  PROCEDURE user_exception IS
  BEGIN
    RAISE credit_too_low;
  EXCEPTION
    WHEN credit_too_low THEN
      DBMS_OUTPUT.PUT_LINE('caught credit_too_low');
  END user_exception;

  PROCEDURE app_error(p_credit IN NUMBER) IS
  BEGIN
    IF p_credit < 100 THEN
      RAISE_APPLICATION_ERROR(-20001, 'credit too low: ' || p_credit);
    END IF;
    DBMS_OUTPUT.PUT_LINE('ok');
  END app_error;

  PROCEDURE propagation IS
    v_x NUMBER;
    PROCEDURE inner IS
    BEGIN
      v_x := 1 / 0;
    END inner;
  BEGIN
    BEGIN
      inner;
    EXCEPTION
      WHEN ZERO_DIVIDE THEN
        DBMS_OUTPUT.PUT_LINE('inner failed');
        RAISE;
    END;
  EXCEPTION
    WHEN OTHERS THEN
      DBMS_OUTPUT.PUT_LINE('outer ' || SQLCODE);
  END propagation;

  PROCEDURE place_order(p_customer IN NUMBER, p_total IN NUMBER, p_id OUT NUMBER) IS
  BEGIN
    INSERT INTO kw_suite_order (id, customer_id, total) VALUES (kw_suite_seq.NEXTVAL, p_customer, p_total) RETURNING id INTO p_id;
    DBMS_OUTPUT.PUT_LINE('order ' || p_id);
    COMMIT;
  END place_order;

  PROCEDURE raise_credit(p_city IN VARCHAR2) IS
  BEGIN
    UPDATE kw_suite_customer SET credit = credit + 10 WHERE city = p_city;
    DBMS_OUTPUT.PUT_LINE(SQL%ROWCOUNT || ' updated');
    COMMIT;
  END raise_credit;

  PROCEDURE delete_and_undo IS
  BEGIN
    DELETE FROM kw_suite_order WHERE status = 'NEW';
    DBMS_OUTPUT.PUT_LINE(SQL%ROWCOUNT || ' deleted');
    ROLLBACK;
  END delete_and_undo;

  PROCEDURE merge_customer(p_id IN NUMBER, p_name IN VARCHAR2) IS
  BEGIN
    MERGE INTO kw_suite_customer c
      USING (SELECT p_id AS id, p_name AS name FROM dual) s
      ON (c.id = s.id)
      WHEN MATCHED THEN UPDATE SET c.name = s.name
      WHEN NOT MATCHED THEN INSERT (id, name, city, credit) VALUES (s.id, s.name, 'Hue', 0);
    DBMS_OUTPUT.PUT_LINE(SQL%ROWCOUNT || ' merged');
  END merge_customer;

  PROCEDURE double_it(p_val IN OUT NUMBER) IS
  BEGIN
    p_val := p_val * 2;
  END double_it;

  FUNCTION discount(p_total IN NUMBER, p_rate IN NUMBER DEFAULT 0.1) RETURN NUMBER IS
  BEGIN
    RETURN p_total * p_rate;
  END discount;

  PROCEDURE defaults_and_names IS
  BEGIN
    DBMS_OUTPUT.PUT_LINE(discount(200));
    DBMS_OUTPUT.PUT_LINE(discount(p_rate => 0.5, p_total => 100));
  END defaults_and_names;

  PROCEDURE nested IS
    v_total NUMBER := 0;
    FUNCTION add_tax(p NUMBER) RETURN NUMBER IS
    BEGIN
      RETURN p * 1.1;
    END add_tax;
  BEGIN
    v_total := add_tax(100);
    DBMS_OUTPUT.PUT_LINE(v_total);
  END nested;

  PROCEDURE counter IS
  BEGIN
    g_calls := g_calls + 1;
    log_call;
    DBMS_OUTPUT.PUT_LINE(g_ready || ' ' || g_calls);
  END counter;

  PROCEDURE log_call IS
  BEGIN
    g_calls := g_calls + 1;
  END log_call;

  PROCEDURE dynamic_read IS
    v_n NUMBER;
  BEGIN
    EXECUTE IMMEDIATE 'SELECT COUNT(*) FROM kw_suite_customer WHERE city = :c' INTO v_n USING 'Hanoi';
    DBMS_OUTPUT.PUT_LINE(v_n);
  END dynamic_read;

  PROCEDURE dynamic_write IS
  BEGIN
    EXECUTE IMMEDIATE 'UPDATE kw_suite_order SET status = :s WHERE id = :i' USING 'PAID', 1;
    DBMS_OUTPUT.PUT_LINE(SQL%ROWCOUNT);
  END dynamic_write;

  PROCEDURE forall_update IS
    v_ids id_list := id_list(1, 3);
  BEGIN
    FORALL i IN 1 .. v_ids.COUNT
      UPDATE kw_suite_customer SET credit = credit - 1 WHERE id = v_ids(i);
    DBMS_OUTPUT.PUT_LINE(SQL%ROWCOUNT);
  END forall_update;

  PROCEDURE builtins IS
    v_text VARCHAR2(20);
  BEGIN
    DBMS_OUTPUT.PUT_LINE(NVL(NULL, 'none'));
    -- DECODE exists only inside SQL statements.
    SELECT DECODE(2, 1, 'one', 2, 'two', 'other') INTO v_text FROM dual;
    DBMS_OUTPUT.PUT_LINE(v_text);
    DBMS_OUTPUT.PUT_LINE(SUBSTR('kernway', 1, 4));
    DBMS_OUTPUT.PUT_LINE(UPPER('vip') || LENGTH('VIP-7'));
    DBMS_OUTPUT.PUT_LINE(ROUND(2.345, 2));
    DBMS_OUTPUT.PUT_LINE(TO_CHAR(DATE '2026-12-01', 'DD/MM/YYYY'));
    DBMS_OUTPUT.PUT_LINE(MOD(17, 5) || ' ' || TRUNC(7.9));
    IF '' IS NULL THEN
      DBMS_OUTPUT.PUT_LINE('empty is null');
    END IF;
  END builtins;

  PROCEDURE sum_loop IS
    v_sum NUMBER := 0;
  BEGIN
    FOR i IN 1 .. 3 LOOP
      v_sum := v_sum + i * 10; -- @SUM_LINE
    END LOOP;
    DBMS_OUTPUT.PUT_LINE(v_sum);
  END sum_loop;

  PROCEDURE other_package IS
  BEGIN
    kw_suite_log.note('from kw_suite');
    DBMS_OUTPUT.PUT_LINE('back');
  END other_package;

  PROCEDURE assoc_iterate IS
    TYPE stock_map IS TABLE OF NUMBER INDEX BY VARCHAR2(10);
    v_stock stock_map;
    k       VARCHAR2(10);
  BEGIN
    v_stock('tea') := 4;
    v_stock('cake') := 2;
    v_stock('milk') := 0;
    k := v_stock.FIRST;
    WHILE k IS NOT NULL LOOP
      DBMS_OUTPUT.PUT_LINE(k || '=' || v_stock(k));
      k := v_stock.NEXT(k);
    END LOOP;
  END assoc_iterate;

  PROCEDURE keep_going IS
  BEGIN
    FOR i IN 1 .. 3 LOOP
      BEGIN
        IF i = 2 THEN
          RAISE VALUE_ERROR;
        END IF;
        DBMS_OUTPUT.PUT_LINE('row ' || i);
      EXCEPTION
        WHEN VALUE_ERROR THEN
          DBMS_OUTPUT.PUT_LINE('skip ' || i);
      END;
    END LOOP;
  END keep_going;
  PROCEDURE exit_outer IS
    v_out VARCHAR2(50);
  BEGIN
    <<outer>>
    FOR i IN 1 .. 3 LOOP
      FOR j IN 1 .. 3 LOOP
        EXIT outer WHEN i = 2 AND j = 2;
        v_out := v_out || i || j || ' ';
      END LOOP;
    END LOOP outer;
    DBMS_OUTPUT.PUT_LINE(TRIM(v_out));
  END exit_outer;

  PROCEDURE null_rules IS
    v_n NUMBER;
  BEGIN
    DBMS_OUTPUT.PUT_LINE('a' || NULL || 'b');
    WHILE v_n > 0 LOOP
      DBMS_OUTPUT.PUT_LINE('never');
    END LOOP;
    IF v_n IS NULL AND NVL(v_n, 0) + 1 = 1 THEN
      DBMS_OUTPUT.PUT_LINE('null handled');
    END IF;
    IF NOT (v_n = 1) THEN
      DBMS_OUTPUT.PUT_LINE('not null = 1');
    ELSE
      DBMS_OUTPUT.PUT_LINE('NOT NULL is not true');
    END IF;
  END null_rules;

  PROCEDURE numbers_and_dates IS
    v_d DATE := DATE '2026-12-01';
  BEGIN
    DBMS_OUTPUT.PUT_LINE(ROUND(1 / 3, 4));
    DBMS_OUTPUT.PUT_LINE(TO_CHAR(v_d + 30, 'YYYY-MM-DD'));
    DBMS_OUTPUT.PUT_LINE(TO_CHAR(ADD_MONTHS(v_d, 2), 'YYYY-MM-DD'));
    DBMS_OUTPUT.PUT_LINE(MONTHS_BETWEEN(DATE '2027-03-01', v_d));
    DBMS_OUTPUT.PUT_LINE(0.1 + 0.2);
    DBMS_OUTPUT.PUT_LINE(POWER(2, 10) || ' ' || ABS(-7) || ' ' || CEIL(1.2) || ' ' || FLOOR(-1.2));
  END numbers_and_dates;

  PROCEDURE strings IS
  BEGIN
    DBMS_OUTPUT.PUT_LINE(INSTR('kernway', 'way'));
    DBMS_OUTPUT.PUT_LINE(LPAD('7', 3, '0') || ' ' || RPAD('ab', 4, '.'));
    DBMS_OUTPUT.PUT_LINE(REPLACE('a-b-c', '-', '+'));
    DBMS_OUTPUT.PUT_LINE('[' || TRIM('  x  ') || '][' || LTRIM('xxy', 'x') || ']');
    DBMS_OUTPUT.PUT_LINE(INITCAP('hello world'));
    DBMS_OUTPUT.PUT_LINE(LENGTH(''));
  END strings;

  PROCEDURE bulk_limit IS
    CURSOR c IS SELECT id FROM kw_suite_customer ORDER BY id;
    v_ids id_list;
  BEGIN
    OPEN c;
    LOOP
      FETCH c BULK COLLECT INTO v_ids LIMIT 2;
      EXIT WHEN v_ids.COUNT = 0;
      DBMS_OUTPUT.PUT_LINE('batch ' || v_ids.COUNT);
    END LOOP;
    CLOSE c;
  END bulk_limit;

  PROCEDURE records_in_collection IS
    TYPE cust_list IS TABLE OF kw_suite_customer%ROWTYPE;
    v_all cust_list;
  BEGIN
    SELECT * BULK COLLECT INTO v_all FROM kw_suite_customer WHERE credit > 100 ORDER BY id;
    FOR i IN 1 .. v_all.COUNT LOOP
      DBMS_OUTPUT.PUT_LINE(v_all(i).name || '@' || v_all(i).city);
    END LOOP;
  END records_in_collection;

  FUNCTION name_of(p_id IN NUMBER) RETURN VARCHAR2 IS
    v_name VARCHAR2(20);
  BEGIN
    SELECT name INTO v_name FROM kw_suite_customer WHERE id = p_id;
    RETURN v_name;
  END name_of;

  PROCEDURE function_raises IS
  BEGIN
    DBMS_OUTPUT.PUT_LINE(name_of(2));
    DBMS_OUTPUT.PUT_LINE(name_of(42));
  EXCEPTION
    WHEN NO_DATA_FOUND THEN
      DBMS_OUTPUT.PUT_LINE('no customer 42');
  END function_raises;

  PROCEDURE exception_init IS
    e_low EXCEPTION;
    PRAGMA EXCEPTION_INIT(e_low, -20002);
  BEGIN
    RAISE_APPLICATION_ERROR(-20002, 'too low');
  EXCEPTION
    WHEN e_low THEN
      DBMS_OUTPUT.PUT_LINE('e_low: ' || SQLERRM);
  END exception_init;

  PROCEDURE savepoints IS
  BEGIN
    UPDATE kw_suite_customer SET credit = 0 WHERE id = 2;
    SAVEPOINT before_delete;
    DELETE FROM kw_suite_order WHERE id = 2;
    ROLLBACK TO before_delete;
    COMMIT;
  END savepoints;

  PROCEDURE early_return(p_flag IN NUMBER) IS
  BEGIN
    DBMS_OUTPUT.PUT_LINE('start');
    IF p_flag = 1 THEN
      RETURN;
    END IF;
    DBMS_OUTPUT.PUT_LINE('end');
  END early_return;

  FUNCTION factorial(p_n IN NUMBER) RETURN NUMBER IS
  BEGIN
    IF p_n <= 1 THEN
      RETURN 1;
    END IF;
    RETURN p_n * factorial(p_n - 1);
  END factorial;
  PROCEDURE function_in_sql IS
    v_d NUMBER;
  BEGIN
    -- The package's own function, unqualified, inside a SQL statement.
    SELECT discount(credit) INTO v_d FROM kw_suite_customer WHERE id = 1;
    DBMS_OUTPUT.PUT_LINE(v_d);
    UPDATE kw_suite_customer SET credit = credit - discount(credit, 0.5) WHERE id = 3;
    DBMS_OUTPUT.PUT_LINE(SQL%ROWCOUNT);
  END function_in_sql;
BEGIN
  g_ready := 'ready';
END kw_suite;
/
