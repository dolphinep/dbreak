create table categories (
    id          serial primary key,
    parent_id   integer references categories (id) on delete set null,
    name        text not null unique
);

create table products (
    id          serial primary key,
    sku         text not null unique,
    name        text not null,
    price       numeric(10, 2) not null,
    stock       integer not null default 0
);

create table product_categories (
    product_id  integer not null references products (id) on delete cascade,
    category_id integer not null references categories (id) on delete cascade,
    primary key (product_id, category_id)
);
