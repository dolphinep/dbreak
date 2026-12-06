create type order_status as enum ('new', 'paid', 'shipped');

alter table orders add column status order_status not null default 'new';
alter table orders add column note text;
alter table products add constraint products_price_check check (price >= 0);
create index orders_customer_idx on orders (customer_id);
