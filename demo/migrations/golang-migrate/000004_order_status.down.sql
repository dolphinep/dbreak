-- Deliberately incomplete: `orders.note` is left behind, so the import's
-- down check has something to report (DBreak demo).
drop index orders_customer_idx;
alter table products drop constraint products_price_check;
alter table orders drop column status;
drop type order_status;
