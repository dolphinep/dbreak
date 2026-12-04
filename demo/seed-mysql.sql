-- The V4 `shop` schema adapted to MySQL 8 for the V5 demo (demo/mysql.sh
-- loads it into the `breakfast` database). Same 12 tables and relations;
-- MySQL differences: auto_increment keys, InnoDB foreign keys with their
-- on delete actions, a json column, a recursive CTE for the data, and one
-- table without a primary key (`audit_log`, read-only in the grid).

set foreign_key_checks = 0;
drop view if exists order_totals;
drop table if exists audit_log, reviews, shipments, payments, order_items, orders,
    cart_items, carts, product_categories, products, categories, addresses, customers;
set foreign_key_checks = 1;
set session cte_max_recursion_depth = 5000;

create table customers (
    id          int primary key auto_increment,
    email       varchar(120) not null unique,
    full_name   varchar(120) not null,
    created_at  datetime not null default current_timestamp
);

create table addresses (
    id          int primary key auto_increment,
    customer_id int not null,
    line1       varchar(200) not null,
    city        varchar(80) not null,
    postcode    varchar(10) not null,
    country     char(2) not null default 'TH',
    key addresses_customer_idx (customer_id),
    constraint addresses_customer_fk foreign key (customer_id)
        references customers (id) on delete cascade
);

create table categories (
    id          int primary key auto_increment,
    parent_id   int,
    name        varchar(80) not null unique,
    constraint categories_parent_fk foreign key (parent_id)
        references categories (id) on delete set null
);

create table products (
    id          int primary key auto_increment,
    sku         varchar(40) not null unique,
    name        varchar(120) not null,
    price       decimal(10, 2) not null check (price >= 0),
    stock       int not null default 0,
    attrs       json
);

create table product_categories (
    product_id  int not null,
    category_id int not null,
    primary key (product_id, category_id),
    constraint pc_product_fk foreign key (product_id) references products (id) on delete cascade,
    constraint pc_category_fk foreign key (category_id) references categories (id) on delete cascade
);

create table carts (
    id          int primary key auto_increment,
    customer_id int,
    updated_at  datetime not null default current_timestamp on update current_timestamp,
    constraint carts_customer_fk foreign key (customer_id) references customers (id) on delete set null
);

create table cart_items (
    cart_id     int not null,
    product_id  int not null,
    qty         int not null default 1 check (qty > 0),
    primary key (cart_id, product_id),
    constraint ci_cart_fk foreign key (cart_id) references carts (id) on delete cascade,
    constraint ci_product_fk foreign key (product_id) references products (id) on delete restrict
);

create table orders (
    id                  int primary key auto_increment,
    customer_id         int not null,
    shipping_address_id int,
    status              enum('new', 'paid', 'shipped') not null default 'new',
    placed_at           datetime not null default current_timestamp,
    key orders_customer_idx (customer_id),
    constraint orders_customer_fk foreign key (customer_id) references customers (id) on delete restrict,
    constraint orders_address_fk foreign key (shipping_address_id) references addresses (id) on delete set null
);

create table order_items (
    order_id    int not null,
    line_no     int not null,
    product_id  int not null,
    qty         int not null,
    unit_price  decimal(10, 2) not null,
    primary key (order_id, line_no),
    constraint oi_order_fk foreign key (order_id) references orders (id) on delete cascade,
    constraint oi_product_fk foreign key (product_id) references products (id)
);

-- One payment per order: the unique FK makes this a 1:1 relation.
create table payments (
    id          int primary key auto_increment,
    order_id    int not null unique,
    method      varchar(20) not null,
    amount      decimal(10, 2) not null,
    paid_at     datetime,
    constraint payments_order_fk foreign key (order_id) references orders (id) on delete cascade
);

create table shipments (
    id          int primary key auto_increment,
    order_id    int not null,
    address_id  int not null,
    carrier     varchar(40),
    shipped_at  datetime,
    constraint shipments_order_fk foreign key (order_id) references orders (id) on delete cascade,
    constraint shipments_address_fk foreign key (address_id) references addresses (id)
);

create table reviews (
    id          int primary key auto_increment,
    product_id  int not null,
    customer_id int,
    stars       tinyint not null check (stars between 1 and 5),
    body        text,
    constraint reviews_product_fk foreign key (product_id) references products (id) on delete cascade,
    constraint reviews_customer_fk foreign key (customer_id) references customers (id) on delete set null
);

-- No primary key: MySQL has no row id, so the grid keeps these rows read-only.
create table audit_log (
    at      datetime not null default current_timestamp,
    action  varchar(40) not null,
    detail  text
);

create view order_totals as
select o.id as order_id, o.status, sum(i.qty * i.unit_price) as total
from orders o join order_items i on i.order_id = o.id
group by o.id, o.status;

insert into customers (email, full_name)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 120)
select concat('customer', n, '@example.com'), concat('Customer ', n) from g;

insert into addresses (customer_id, line1, city, postcode)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 150)
select 1 + (n % 120), concat(n, ' Sukhumvit Rd'), 'Bangkok', '10110' from g;

insert into categories (parent_id, name) values
    (null, 'Breakfast'), (1, 'Coffee'), (1, 'Bakery'), (3, 'Croissants'), (null, 'Kitchen');

insert into products (sku, name, price, stock, attrs)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 60)
select concat('SKU-', n), concat('Product ', n), 20 + (n % 50) * 3.5, n % 40,
       json_object('origin', 'TH', 'vegan', n % 2 = 0) from g;

insert into product_categories
with recursive g(n) as (select 1 union all select n + 1 from g where n < 60)
select n, 1 + (n % 5) from g;

insert into carts (customer_id)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 40)
select 1 + (n % 120) from g;

insert ignore into cart_items (cart_id, product_id, qty)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 90)
select 1 + (n % 40), 1 + (n % 60), 1 + (n % 3) from g;

insert into orders (customer_id, shipping_address_id, status)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 400)
select 1 + (n % 120), 1 + (n % 150), elt(1 + n % 3, 'new', 'paid', 'shipped') from g;

insert into order_items (order_id, line_no, product_id, qty, unit_price)
with recursive g(n) as (select 0 union all select n + 1 from g where n < 1199)
select 1 + (n % 400), 1 + floor(n / 400), 1 + (n % 60), 1 + (n % 4), 25 from g;

insert into payments (order_id, method, amount, paid_at)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 300)
select n, 'card', 100, now() from g;

insert into shipments (order_id, address_id, carrier, shipped_at)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 200)
select n, 1 + (n % 150), 'Kerry', now() from g;

insert into reviews (product_id, customer_id, stars, body)
with recursive g(n) as (select 1 union all select n + 1 from g where n < 250)
select 1 + (n % 60), 1 + (n % 120), 1 + (n % 5), 'tasty' from g;

insert into audit_log (action, detail) values
    ('import', 'seed loaded'), ('note', 'no primary key here: the grid is read-only');

analyze table customers, addresses, categories, products, product_categories, carts,
    cart_items, orders, order_items, payments, shipments, reviews, audit_log;
