-- The V4 `shop` schema adapted to SQLite for the V5 demo (demo/sqlite.sh
-- builds demo/shop.sqlite from it). Same 12 tables and relations; SQLite
-- differences: integer primary key instead of serial (the rowid), text dates,
-- no schemas (everything is in `main`), recursive CTEs instead of
-- generate_series, and one table without a primary key (`audit_log`) to show
-- edits by rowid.

pragma foreign_keys = on;

create table customers (
    id          integer primary key,
    email       text not null unique,
    full_name   text not null,
    created_at  datetime not null default current_timestamp
);

create table addresses (
    id          integer primary key,
    customer_id integer not null references customers (id) on delete cascade,
    line1       text not null,
    city        text not null,
    postcode    text not null,
    country     char(2) not null default 'TH'
);
create index addresses_customer_idx on addresses (customer_id);

create table categories (
    id          integer primary key,
    parent_id   integer references categories (id) on delete set null,
    name        text not null unique
);

create table products (
    id          integer primary key,
    sku         text not null unique,
    name        text not null,
    price       decimal(10, 2) not null check (price >= 0),
    stock       integer not null default 0
);

create table product_categories (
    product_id  integer not null references products (id) on delete cascade,
    category_id integer not null references categories (id) on delete cascade,
    primary key (product_id, category_id)
);

create table carts (
    id          integer primary key,
    customer_id integer references customers (id) on delete set null,
    updated_at  datetime not null default current_timestamp
);

create table cart_items (
    cart_id     integer not null references carts (id) on delete cascade,
    product_id  integer not null references products (id) on delete restrict,
    qty         integer not null default 1 check (qty > 0),
    primary key (cart_id, product_id)
);

create table orders (
    id                  integer primary key,
    customer_id         integer not null references customers (id) on delete restrict,
    shipping_address_id integer references addresses (id) on delete set null,
    status              text not null default 'new',
    placed_at           datetime not null default current_timestamp
);
create index orders_customer_idx on orders (customer_id);

create table order_items (
    order_id    integer not null references orders (id) on delete cascade,
    line_no     integer not null,
    product_id  integer not null references products (id),
    qty         integer not null,
    unit_price  decimal(10, 2) not null,
    primary key (order_id, line_no)
);

-- One payment per order: the unique FK makes this a 1:1 relation.
create table payments (
    id          integer primary key,
    order_id    integer not null unique references orders (id) on delete cascade,
    method      text not null,
    amount      decimal(10, 2) not null,
    paid_at     datetime
);

create table shipments (
    id          integer primary key,
    order_id    integer not null references orders (id) on delete cascade,
    address_id  integer not null references addresses (id),
    carrier     text,
    shipped_at  datetime
);

create table reviews (
    id          integer primary key,
    product_id  integer not null references products (id) on delete cascade,
    customer_id integer references customers (id) on delete set null,
    stars       smallint not null check (stars between 1 and 5),
    body        text
);

-- No primary key: the grid edits these rows by rowid.
create table audit_log (
    at      datetime not null default current_timestamp,
    action  text not null,
    detail  text
);

create view order_totals as
select o.id as order_id, o.status, sum(i.qty * i.unit_price) as total
from orders o join order_items i on i.order_id = o.id
group by o.id, o.status;

-- A little data, so the row-count badges and the graph sizes mean something.
with recursive g(n) as (select 1 union all select n + 1 from g where n < 120)
insert into customers (email, full_name)
select printf('customer%d@example.com', n), printf('Customer %d', n) from g;

with recursive g(n) as (select 1 union all select n + 1 from g where n < 150)
insert into addresses (customer_id, line1, city, postcode)
select 1 + (n % 120), printf('%d Sukhumvit Rd', n), 'Bangkok', '10110' from g;

insert into categories (parent_id, name) values
    (null, 'Breakfast'), (1, 'Coffee'), (1, 'Bakery'), (3, 'Croissants'), (null, 'Kitchen');

with recursive g(n) as (select 1 union all select n + 1 from g where n < 60)
insert into products (sku, name, price, stock)
select printf('SKU-%d', n), printf('Product %d', n), 20 + (n % 50) * 3.5, n % 40 from g;

with recursive g(n) as (select 1 union all select n + 1 from g where n < 60)
insert into product_categories select n, 1 + (n % 5) from g;

with recursive g(n) as (select 1 union all select n + 1 from g where n < 40)
insert into carts (customer_id) select 1 + (n % 120) from g;

with recursive g(n) as (select 1 union all select n + 1 from g where n < 90)
insert or ignore into cart_items (cart_id, product_id, qty)
select 1 + (n % 40), 1 + (n % 60), 1 + (n % 3) from g;

with recursive g(n) as (select 1 union all select n + 1 from g where n < 400)
insert into orders (customer_id, shipping_address_id, status)
select 1 + (n % 120), 1 + (n % 150),
       case n % 3 when 0 then 'new' when 1 then 'paid' else 'shipped' end
from g;

with recursive g(n) as (select 0 union all select n + 1 from g where n < 1199)
insert into order_items (order_id, line_no, product_id, qty, unit_price)
select 1 + (n % 400), 1 + (n / 400), 1 + (n % 60), 1 + (n % 4), 25 from g;

with recursive g(n) as (select 1 union all select n + 1 from g where n < 300)
insert into payments (order_id, method, amount, paid_at)
select n, 'card', 100, datetime('now') from g;

with recursive g(n) as (select 1 union all select n + 1 from g where n < 200)
insert into shipments (order_id, address_id, carrier, shipped_at)
select n, 1 + (n % 150), 'Kerry', datetime('now') from g;

with recursive g(n) as (select 1 union all select n + 1 from g where n < 250)
insert into reviews (product_id, customer_id, stars, body)
select 1 + (n % 60), 1 + (n % 120), 1 + (n % 5), 'tasty' from g;

insert into audit_log (action, detail) values
    ('import', 'seed loaded'), ('note', 'no primary key here: edits go by rowid');

analyze;
