-- W2c demo objects for Go to anything / Find in files: a view and a
-- function in their own schema. Loaded by demo/up.sh after seed-erd.sql.
create schema if not exists reports;
comment on schema reports is 'W2c demo: a view and a function';

create or replace view reports.menu_prices as
    select id, name, price
    from public.menu
    where price < 100;

create or replace function reports.menu_revenue(p_menu integer)
returns numeric
language sql stable
as $$
    select coalesce(sum(o.qty * m.price), 0)
    from public.orders o
    join public.menu m on m.id = o.menu_id
    where m.id = p_menu
$$;
