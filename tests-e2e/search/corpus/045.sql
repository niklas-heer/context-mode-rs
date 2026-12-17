-- 0042_split_customer_address.sql
BEGIN;

CREATE TABLE customer_address (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    customer_id bigint NOT NULL REFERENCES customer (id) ON DELETE CASCADE,
    street      text NOT NULL,
    postal_code text NOT NULL,
    valid_from  date NOT NULL DEFAULT current_date
);

INSERT INTO customer_address (customer_id, street, postal_code)
SELECT id, street, postal_code FROM customer WHERE street IS NOT NULL;

CREATE UNIQUE INDEX CONCURRENTLY customer_address_current_idx
    ON customer_address (customer_id, valid_from DESC);

ALTER TABLE customer DROP COLUMN street, DROP COLUMN postal_code;

COMMIT;
