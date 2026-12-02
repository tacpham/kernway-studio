-- kernway studio sample: a tiny coffee shop for the PL/SQL simulator.
-- Run the files of this folder in order (01, 02, order_pkg.pks, order_pkg.pkb)
-- on an Oracle schema you may write to — e.g. the Docker image
-- gvenzl/oracle-free, user/password of your choice, service FREEPDB1.

-- Start clean (only this sample's objects).
BEGIN
  FOR t IN (SELECT table_name FROM user_tables
             WHERE table_name IN ('SHOP_AUDIT', 'ORDER_LINES', 'ORDERS', 'CART', 'STOCK', 'PRODUCTS', 'CUSTOMERS')) LOOP
    EXECUTE IMMEDIATE 'DROP TABLE ' || t.table_name || ' CASCADE CONSTRAINTS PURGE';
  END LOOP;
  FOR s IN (SELECT sequence_name FROM user_sequences WHERE sequence_name IN ('ORDERS_SEQ', 'AUDIT_SEQ')) LOOP
    EXECUTE IMMEDIATE 'DROP SEQUENCE ' || s.sequence_name;
  END LOOP;
END;
/

CREATE TABLE customers (
  id     NUMBER PRIMARY KEY,
  name   VARCHAR2(100) NOT NULL,
  status VARCHAR2(20) DEFAULT 'ACTIVE' NOT NULL,
  tier   VARCHAR2(10) DEFAULT 'STANDARD' NOT NULL
);
CREATE TABLE products (id NUMBER PRIMARY KEY, name VARCHAR2(100) NOT NULL, price NUMBER(10,2) NOT NULL);
CREATE TABLE stock (product_id NUMBER PRIMARY KEY REFERENCES products (id), qty NUMBER NOT NULL);
CREATE TABLE cart (
  customer_id NUMBER REFERENCES customers (id),
  product_id  NUMBER REFERENCES products (id),
  qty         NUMBER NOT NULL,
  PRIMARY KEY (customer_id, product_id)
);
CREATE TABLE orders (
  id          NUMBER PRIMARY KEY,
  customer_id NUMBER REFERENCES customers (id),
  status      VARCHAR2(20) NOT NULL,
  total       NUMBER(12,2),
  created     DATE DEFAULT SYSDATE
);
CREATE TABLE order_lines (order_id NUMBER REFERENCES orders (id), product_id NUMBER, qty NUMBER, price NUMBER(10,2));
CREATE TABLE shop_audit (id NUMBER PRIMARY KEY, event VARCHAR2(200), created DATE);
CREATE SEQUENCE orders_seq START WITH 1001;
CREATE SEQUENCE audit_seq;

-- Fires on every new order (the simulator lists it on the write; it does not run it).
CREATE OR REPLACE TRIGGER orders_audit AFTER INSERT ON orders FOR EACH ROW
BEGIN
  INSERT INTO shop_audit (id, event, created) VALUES (audit_seq.NEXTVAL, 'order ' || :NEW.id, SYSDATE);
END;
/

INSERT INTO customers VALUES (1, 'Lan', 'ACTIVE', 'GOLD');
INSERT INTO customers VALUES (2, 'Minh', 'ACTIVE', 'STANDARD');
INSERT INTO customers VALUES (3, 'Tuan', 'BLOCKED', 'STANDARD');
INSERT INTO products VALUES (10, 'Coffee beans 1kg', 18.50);
INSERT INTO products VALUES (11, 'Grinder', 79.00);
INSERT INTO products VALUES (12, 'Paper filters', 4.25);
INSERT INTO stock VALUES (10, 40);
INSERT INTO stock VALUES (11, 1);
INSERT INTO stock VALUES (12, 200);
-- Lan: three products. Minh: two grinders, but only one is in stock.
INSERT INTO cart VALUES (1, 10, 2);
INSERT INTO cart VALUES (1, 11, 1);
INSERT INTO cart VALUES (1, 12, 3);
INSERT INTO cart VALUES (2, 11, 2);
COMMIT;
