-- X6 demo objects (idempotent): a CHECK constraint and a trigger on
-- shop.orders for the Structure tab, shown in the explorer under `shop`.
alter table shop.orders drop constraint if exists orders_status_known;
alter table shop.orders add constraint orders_status_known
    check (status in ('new', 'paid', 'shipped', 'cancelled'));

create or replace function shop.orders_lower_status() returns trigger
language plpgsql as $$
begin
    new.status := lower(new.status);
    return new;
end
$$;

drop trigger if exists orders_lower_status on shop.orders;
create trigger orders_lower_status
    before insert or update of status on shop.orders
    for each row execute function shop.orders_lower_status();
