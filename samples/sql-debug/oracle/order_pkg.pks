CREATE OR REPLACE PACKAGE order_pkg AS
  FUNCTION cart_total(p_customer IN NUMBER) RETURN NUMBER;
  FUNCTION discount(p_total IN NUMBER, p_tier IN VARCHAR2) RETURN NUMBER;
  PROCEDURE place_order(p_customer IN NUMBER, p_order_id OUT NUMBER);
  PROCEDURE cancel_order(p_order_id IN NUMBER);
END order_pkg;
/
