CREATE TABLE IF NOT EXISTS orders (
    id          BIGINT PRIMARY KEY,
    customer_id BIGINT NOT NULL,
    total       DOUBLE NOT NULL,
    status      VARCHAR(20) NOT NULL
);
