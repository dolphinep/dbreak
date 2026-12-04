-- Second demo schema for the V4 ERD: a small shop with 12 related tables.
-- Loaded by demo/up.sh after seed.sql. Covers 1:N and 1:1 relations, a
-- self-reference (categories.parent_id), a many-to-many join table, composite
-- keys and every common ON DELETE action.

create schema shop;
comment on schema shop is 'ERD demo: a small online shop';

create table shop.customers (
    id          serial primary key,
    email       text not null unique,
    full_name   text not null,
    created_at  timestamptz not null default now()
);
comment on table shop.customers is 'people who buy things';

create table shop.addresses (
    id          serial primary key,
    customer_id integer not null references shop.customers (id) on delete cascade,
    line1       text not null,
    city        text not null,
    postcode    text not null,
    country     char(2) not null default 'TH'
);
create index addresses_customer_idx on shop.addresses (customer_id);

create table shop.categories (
    id          serial primary key,
    parent_id   integer references shop.categories (id) on delete set null,
    name        text not null unique
);

create table shop.products (
    id          serial primary key,
    sku         text not null unique,
    name        text not null,
    price       numeric(10, 2) not null check (price >= 0),
    stock       integer not null default 0
);

create table shop.product_categories (
    product_id  integer not null references shop.products (id) on delete cascade,
    category_id integer not null references shop.categories (id) on delete cascade,
    primary key (product_id, category_id)
);

create table shop.carts (
    id          serial primary key,
    customer_id integer references shop.customers (id) on delete set null,
    updated_at  timestamptz not null default now()
);

create table shop.cart_items (
    cart_id     integer not null references shop.carts (id) on delete cascade,
    product_id  integer not null references shop.products (id) on delete restrict,
    qty         integer not null default 1 check (qty > 0),
    primary key (cart_id, product_id)
);

create table shop.orders (
    id                  serial primary key,
    customer_id         integer not null references shop.customers (id) on delete restrict,
    shipping_address_id integer references shop.addresses (id) on delete set null,
    status              text not null default 'new',
    placed_at           timestamptz not null default now()
);
create index orders_customer_idx on shop.orders (customer_id);

create table shop.order_items (
    order_id    integer not null references shop.orders (id) on delete cascade,
    line_no     integer not null,
    product_id  integer not null references shop.products (id),
    qty         integer not null,
    unit_price  numeric(10, 2) not null,
    primary key (order_id, line_no)
);

-- One payment per order: the unique FK makes this a 1:1 relation.
create table shop.payments (
    id          serial primary key,
    order_id    integer not null unique references shop.orders (id) on delete cascade,
    method      text not null,
    amount      numeric(10, 2) not null,
    paid_at     timestamptz
);

create table shop.shipments (
    id          serial primary key,
    order_id    integer not null references shop.orders (id) on delete cascade,
    address_id  integer not null references shop.addresses (id),
    carrier     text,
    shipped_at  timestamptz
);

create table shop.reviews (
    id          serial primary key,
    product_id  integer not null references shop.products (id) on delete cascade,
    customer_id integer references shop.customers (id) on delete set null,
    stars       smallint not null check (stars between 1 and 5),
    body        text
);

-- A little data, so the row-count badges and the graph sizes mean something.
insert into shop.customers (email, full_name)
select format('customer%s@example.com', g), format('Customer %s', g)
from generate_series(1, 120) g;

insert into shop.addresses (customer_id, line1, city, postcode)
select 1 + (g % 120), format('%s Sukhumvit Rd', g), 'Bangkok', '10110'
from generate_series(1, 150) g;

insert into shop.categories (parent_id, name) values
    (null, 'Breakfast'), (1, 'Coffee'), (1, 'Bakery'), (3, 'Croissants'), (null, 'Kitchen');

insert into shop.products (sku, name, price, stock)
select format('SKU-%s', g), format('Product %s', g), 20 + (g % 50) * 3.5, g % 40
from generate_series(1, 60) g;

insert into shop.product_categories
select g, 1 + (g % 5) from generate_series(1, 60) g;

insert into shop.carts (customer_id)
select 1 + (g % 120) from generate_series(1, 40) g;

insert into shop.cart_items (cart_id, product_id, qty)
select 1 + (g % 40), 1 + (g % 60), 1 + (g % 3) from generate_series(1, 90) g
on conflict do nothing;

insert into shop.orders (customer_id, shipping_address_id, status)
select 1 + (g % 120), 1 + (g % 150), (array['new', 'paid', 'shipped'])[1 + g % 3]
from generate_series(1, 400) g;

insert into shop.order_items (order_id, line_no, product_id, qty, unit_price)
select 1 + (g % 400), 1 + (g / 400), 1 + (g % 60), 1 + (g % 4), 25
from generate_series(0, 1199) g;

insert into shop.payments (order_id, method, amount, paid_at)
select g, 'card', 100, now() from generate_series(1, 300) g;

insert into shop.shipments (order_id, address_id, carrier, shipped_at)
select g, 1 + (g % 150), 'Kerry', now() from generate_series(1, 200) g;

insert into shop.reviews (product_id, customer_id, stars, body)
select 1 + (g % 60), 1 + (g % 120), 1 + (g % 5), 'tasty'
from generate_series(1, 250) g;

-- Row estimates come from the planner statistics.
analyze;
