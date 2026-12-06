create table orders (
    id          serial primary key,
    customer_id integer not null references customers (id) on delete restrict,
    placed_at   timestamptz not null default now()
);

create table order_items (
    order_id    integer not null references orders (id) on delete cascade,
    line_no     integer not null,
    product_id  integer not null references products (id),
    qty         integer not null,
    unit_price  numeric(10, 2) not null,
    primary key (order_id, line_no)
);
