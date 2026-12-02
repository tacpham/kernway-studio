-- A second package: order_pkg calls it, so stepping in loads its source
-- from the database (ALL_SOURCE) into .kernway/db/<connection>/.
CREATE OR REPLACE PACKAGE audit_pkg AS
  PROCEDURE log_event(p_event IN VARCHAR2);
END audit_pkg;
/

CREATE OR REPLACE PACKAGE BODY audit_pkg AS
  PROCEDURE log_event(p_event IN VARCHAR2) IS
  BEGIN
    INSERT INTO shop_audit (id, event, created) VALUES (audit_seq.NEXTVAL, p_event, SYSDATE);
  END log_event;
END audit_pkg;
/
