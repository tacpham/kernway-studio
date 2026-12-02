CREATE OR REPLACE PACKAGE BODY order_pkg AS
  -- Orders placed in this session (package state: see "Package ORDER_PKG" in Variables).
  g_placed NUMBER := 0;

  CURSOR c_cart(p_customer NUMBER) IS
    SELECT c.product_id, c.qty, p.price, p.name
      FROM cart c JOIN products p ON p.id = c.product_id
     WHERE c.customer_id = p_customer
     ORDER BY c.product_id;

  FUNCTION cart_total(p_customer IN NUMBER) RETURN NUMBER IS
    v_total NUMBER := 0;
  BEGIN
    FOR r IN c_cart(p_customer) LOOP
      v_total := v_total + r.qty * r.price;
    END LOOP;
    RETURN v_total;
  END cart_total;

  FUNCTION discount(p_total IN NUMBER, p_tier IN VARCHAR2) RETURN NUMBER IS
  BEGIN
    IF p_tier = 'GOLD' AND p_total >= 100 THEN
      RETURN ROUND(p_total * 0.10, 2);
    ELSIF p_total >= 200 THEN
      RETURN ROUND(p_total * 0.05, 2);
    END IF;
    RETURN 0;
  END discount;

  PROCEDURE place_order(p_customer IN NUMBER, p_order_id OUT NUMBER) IS
    v_status customers.status%TYPE;
    v_tier   customers.tier%TYPE;
    v_total  NUMBER;
    v_stock  NUMBER;
  BEGIN
    SELECT status, tier INTO v_status, v_tier FROM customers WHERE id = p_customer;
    IF v_status <> 'ACTIVE' THEN
      RAISE_APPLICATION_ERROR(-20001, 'customer ' || p_customer || ' is ' || v_status);
    END IF;

    v_total := cart_total(p_customer);
    IF v_total = 0 THEN
      RAISE_APPLICATION_ERROR(-20002, 'the cart is empty');
    END IF;
    v_total := v_total - discount(v_total, v_tier);

    INSERT INTO orders (id, customer_id, status, total)
    VALUES (orders_seq.NEXTVAL, p_customer, 'NEW', v_total)
    RETURNING id INTO p_order_id;

    FOR r IN c_cart(p_customer) LOOP
      SELECT qty INTO v_stock FROM stock WHERE product_id = r.product_id;
      IF v_stock < r.qty THEN
        RAISE_APPLICATION_ERROR(-20003, 'not enough ' || r.name || ': ' || v_stock || ' left');
      END IF;
      INSERT INTO order_lines (order_id, product_id, qty, price)
      VALUES (p_order_id, r.product_id, r.qty, r.price);
      UPDATE stock SET qty = qty - r.qty WHERE product_id = r.product_id;
    END LOOP;

    DELETE FROM cart WHERE customer_id = p_customer;
    audit_pkg.log_event('order ' || p_order_id || ' placed by customer ' || p_customer);
    g_placed := g_placed + 1;
    DBMS_OUTPUT.PUT_LINE('order ' || p_order_id || ': ' || v_total);
    COMMIT;
  EXCEPTION
    WHEN NO_DATA_FOUND THEN
      ROLLBACK;
      RAISE_APPLICATION_ERROR(-20004, 'no customer ' || p_customer);
  END place_order;

  PROCEDURE cancel_order(p_order_id IN NUMBER) IS
    CURSOR c_lines IS SELECT product_id, qty FROM order_lines WHERE order_id = p_order_id;
    v_line  c_lines%ROWTYPE;
    v_count PLS_INTEGER := 0;
  BEGIN
    OPEN c_lines;
    LOOP
      FETCH c_lines INTO v_line;
      EXIT WHEN c_lines%NOTFOUND;
      MERGE INTO stock s
        USING (SELECT v_line.product_id AS product_id FROM dual) x
        ON (s.product_id = x.product_id)
        WHEN MATCHED THEN UPDATE SET s.qty = s.qty + v_line.qty;
      v_count := v_count + 1;
    END LOOP;
    CLOSE c_lines;
    UPDATE orders SET status = 'CANCELLED' WHERE id = p_order_id;
    DBMS_OUTPUT.PUT_LINE(v_count || ' line(s) returned to stock');
  END cancel_order;
END order_pkg;
/
