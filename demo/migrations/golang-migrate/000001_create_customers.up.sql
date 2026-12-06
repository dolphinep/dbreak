-- The shop schema (demo/seed-erd.sql) grown in six golang-migrate steps,
-- for the X5 migration import and timeline. PostgreSQL dialect.
create table customers (
    id          serial primary key,
    email       text not null unique,
    full_name   text not null,
    created_at  timestamptz not null default now()
);
comment on table customers is 'people who buy things';
