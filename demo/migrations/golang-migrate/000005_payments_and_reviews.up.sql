-- One payment per order: the unique FK makes this a 1:1 relation.
create table payments (
    id          serial primary key,
    order_id    integer not null unique references orders (id) on delete cascade,
    method      text not null,
    amount      numeric(10, 2) not null,
    paid_at     timestamptz
);

create table reviews (
    id          serial primary key,
    product_id  integer not null references products (id) on delete cascade,
    customer_id integer references customers (id) on delete set null,
    stars       smallint not null check (stars between 1 and 5),
    body        text
);

-- Data is not schema: the import counts it and moves on.
insert into payments (order_id, method, amount) select 1, 'card', 0 where false;
