# SQL debugging sample — step through PL/SQL and MySQL procedures without debug mode

Production databases rarely let you turn on debugging (`DBMS_DEBUG_JDWP`,
debug privileges), and running a procedure for real changes data. kernway
studio **simulates** the run instead:

* **Reads run for real.** `SELECT … INTO`, cursors and `FOR r IN (query)` are
  sent to the database (read-only), so you see the real values.
* **Writes never run.** `INSERT`, `UPDATE`, `DELETE` and `MERGE` are
  *previewed*: an UPDATE or DELETE shows the rows its `WHERE` matches (and,
  for UPDATE, the new values in `→COLUMN` columns). An INSERT shows the row it
  would add. Triggers that would fire are listed. `COMMIT` / `ROLLBACK` are
  reported only, and `seq.NEXTVAL` is simulated from the sequence's last
  number, so the sequence is not used up.
* **What each line touches is shown on screen:**
  * `R` / `W` badges in the gutter on every line that reads or writes a table.
    This comes from static analysis, so it works without running anything.
  * During a run, a note at the end of each line:
    `← read CUSTOMERS · 1 row: status='ACTIVE', tier='GOLD'` or
    `→ would write ORDERS · 1 row (simulated, not executed)`.
  * The **Events** window lists every read and write with the exact SQL
    (values filled in) and the rows. Filter it with *Reads* / *Writes*.

Stepping works as for Java: breakpoints (with conditions and logpoints),
Step Over / Into / Out, the call stack, and Variables. Variables groups
locals, parameters, `SQL%ROWCOUNT`, the package's globals, cursors, and the
writes still pending. The console evaluates expressions in the paused frame;
`v_total := 0` changes a variable. Calls into other packages step into
their source, which is read from the database into `.kernway/db/<connection>/`.

## Files

| File | What |
|---|---|
| `oracle/01_schema.sql` | Tables, sequences, a trigger and sample rows (customers, products, stock, cart, orders) |
| `oracle/02_audit_pkg.sql` | `AUDIT_PKG`: a second package that `ORDER_PKG` calls (its source is loaded from the database when you step in) |
| `oracle/order_pkg.pks` / `.pkb` | `ORDER_PKG`: `PLACE_ORDER`, `CANCEL_ORDER`, `CART_TOTAL`, `DISCOUNT` |
| `mysql/shop.sql` | `ship_order` (cursor loop with `CONTINUE HANDLER FOR NOT FOUND`, `SIGNAL`) and `order_total` |
| `.kernway/launch.json` | The debug scenarios below |

## Set up

1. Start the databases. These are the same images the kernway framework CI uses:

   ```sh
   docker run -d --name oracle -p 1521:1521 -e ORACLE_PASSWORD=change_me \
     -e APP_USER=shop -e APP_USER_PASSWORD=shop_pw gvenzl/oracle-free:23-slim
   docker run -d --name mysql -p 3306:3306 -e MYSQL_ROOT_PASSWORD=change_me \
     -e MYSQL_DATABASE=shop -e MYSQL_USER=shop -e MYSQL_PASSWORD=shop_pw mysql:8.0
   ```

2. Open this folder in kernway studio.
3. In the **Database** tool window, choose **New…** and create two connections:
   * `oracle-docker`: Oracle, `localhost:1521`, service `FREEPDB1`, user `shop`.
   * `mysql-docker`: MySQL, `localhost:3306`, database `shop`, user `shop`.

   The passwords go into the project's encrypted secrets.
4. Install the sample:
   * Open each file under `oracle/` in order, pick `oracle-docker` in the
     editor toolbar, and choose **Run Script**.
   * Do the same for `mysql/shop.sql` with `mysql-docker`.

## Debug scenarios

Pick one in the Run/Debug configurations (or open `order_pkg.pkb` and choose
**🐞 Simulate…** in the editor toolbar), then press F5.

| # | Scenario | What to look at |
|---|---|---|
| 1 | Place an order for customer 1 (happy path) | Step into `CART_TOTAL` (cursor `FOR` loop) and `DISCOUNT`; the `INSERT … RETURNING id INTO p_order_id` gives the simulated id 1001. The `UPDATE stock` preview shows `QTY` and `→QTY`. Step into `AUDIT_PKG.LOG_EVENT` (source loaded from the database). The `ORDERS` write lists the `ORDERS_AUDIT` trigger. `COMMIT` reports 9 writes. Afterwards, nothing in the database has changed. |
| 2 | Blocked customer 3 | `RAISE_APPLICATION_ERROR(-20001, …)`: an unhandled exception ends the run, and you see the message. |
| 3 | Customer 2 orders 2 grinders, 1 in stock | Runs to the stock check *after* the simulated `INSERT INTO orders`, then fails with ORA-20003. That INSERT was only a preview. |
| 4 | Unknown customer 99 | `SELECT … INTO` finds no row → `NO_DATA_FOUND` → the `EXCEPTION` section (`ROLLBACK`, then ORA-20004). |
| 5 | `CART_TOTAL` alone | Set a **conditional breakpoint** on `v_total := v_total + r.qty * r.price` with `r.qty > 1`: it stops for 2 of the 3 rows. A **logpoint** `{r.name}: {r.qty} × {r.price}` prints each row instead. In the console, try `v_total * 2` or `v_total := 0`. |
| 6 | MySQL `ship_order(1)` | Cursor loop with `FETCH … INTO`, the `CONTINUE HANDLER FOR NOT FOUND` ends it, `LEAVE read_loop`; two `UPDATE shop_stock` previews; the final `SELECT CONCAT(…)` result is printed. |
| 7 | MySQL order already shipped | `SIGNAL SQLSTATE '45000'` with its message. |

`CANCEL_ORDER(p_order_id)` shows an explicit cursor (`OPEN` / `FETCH` /
`EXIT WHEN %NOTFOUND` / `CLOSE`) and a `MERGE`. Simulate it on a real order,
for example one you inserted by hand, since simulated orders are never saved.

## Limits (by design)

* A simulated write is not visible to later reads in the same run. A read
  of a table written earlier in the run is flagged in Events.
* Functions called *inside SQL statements* (`SELECT pkg.f(x) FROM t`) run on
  the database, which refuses DML in them (ORA-14551). Functions in PL/SQL
  expressions (`v := pkg.f(x)`) are stepped into.
* Built-in packages other than `DBMS_OUTPUT` (`UTL_HTTP`, `DBMS_SCHEDULER`, …)
  and wrapped code are reported and skipped, never called.
