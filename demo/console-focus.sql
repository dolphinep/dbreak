-- Hand-test script for "run the statement under the caret" (Cmd+Enter).
-- Every statement is read-only and runs on the demo Postgres (demo/up.sh).
-- Put the caret anywhere inside a statement, press Cmd+Enter, and only that
-- statement should highlight and run. Blank lines and comments between
-- statements must not merge neighbours. Semicolons inside strings, comments,
-- casts and dollar quotes must not split a statement.

-- 1. CTE chain + window functions (one statement, ~30 lines)
with monthly as (
    select
        date_trunc('month', o.placed_at)        as month,
        c.id                                    as customer_id,
        c.full_name,
        sum(oi.qty * oi.unit_price)             as revenue,
        count(distinct o.id)                    as orders
    from shop.orders o
    join shop.customers c    on c.id = o.customer_id
    join shop.order_items oi on oi.order_id = o.id
    where o.status <> 'cancelled'
    group by 1, 2, 3
),
ranked as (
    select
        month,
        customer_id,
        full_name,
        revenue,
        orders,
        rank()       over (partition by month order by revenue desc) as rnk,
        sum(revenue) over (partition by month)                       as month_total,
        lag(revenue) over (partition by customer_id order by month)  as prev_revenue
    from monthly
)
select
    to_char(month, 'YYYY-MM')                                  as month,
    full_name,
    revenue,
    round(100.0 * revenue / nullif(month_total, 0), 1)         as pct_of_month,
    revenue - coalesce(prev_revenue, 0)                        as delta_vs_prev,
    orders
from ranked
where rnk <= 3
order by month desc, rnk;


-- 2. Semicolons that must NOT split: in a string, a comment and a cast
select
    p.id,
    p.name,
    'price; with; semicolons' as tricky_text,      -- a ; in a comment
    p.price::numeric(12, 2)   as price,
    $$dollar; quoted; text$$  as dq,
    case
        when p.stock = 0        then 'out'
        when p.stock < 10       then 'low'
        else 'ok'
    end                        as stock_state
from shop.products p
where p.name ilike '%product%'
  and p.price >= 0 /* block comment with ; inside */
order by p.price desc
limit 25;


-- 3. Recursive CTE: category tree with depth and path
with recursive tree as (
    select id, parent_id, name, 0 as depth, name::text as path
    from shop.categories
    where parent_id is null
    union all
    select c.id, c.parent_id, c.name, t.depth + 1, t.path || ' > ' || c.name
    from shop.categories c
    join tree t on t.id = c.parent_id
)
select
    repeat('  ', depth) || name as indented,
    depth,
    path,
    (select count(*) from shop.product_categories pc where pc.category_id = tree.id) as products
from tree
order by path;


-- 4. Lateral join + aggregate filter + json output
select
    c.id,
    c.full_name,
    c.email,
    last3.recent_orders,
    stats.paid_total,
    stats.unpaid_count
from shop.customers c
left join lateral (
    select jsonb_agg(jsonb_build_object(
               'order_id', o.id,
               'status',   o.status,
               'placed',   o.placed_at::date
           ) order by o.placed_at desc) as recent_orders
    from (
        select * from shop.orders o2
        where o2.customer_id = c.id
        order by o2.placed_at desc
        limit 3
    ) o
) last3 on true
left join lateral (
    select
        coalesce(sum(p.amount) filter (where p.paid_at is not null), 0) as paid_total,
        count(*)               filter (where p.paid_at is null)        as unpaid_count
    from shop.orders o
    left join shop.payments p on p.order_id = o.id
    where o.customer_id = c.id
) stats on true
where last3.recent_orders is not null
order by stats.paid_total desc nulls last
limit 20;


-- 5. Product performance with reviews, grouping sets, having
select
    coalesce(cat.name, '(all categories)')   as category,
    coalesce(p.name,   '(all products)')     as product,
    count(distinct o.id)                     as orders,
    sum(oi.qty)                              as units,
    sum(oi.qty * oi.unit_price)              as revenue,
    round(avg(r.stars), 2)                   as avg_stars,
    count(r.id)                              as reviews
from shop.products p
left join shop.product_categories pc on pc.product_id = p.id
left join shop.categories cat        on cat.id = pc.category_id
left join shop.order_items oi        on oi.product_id = p.id
left join shop.orders o              on o.id = oi.order_id and o.status in ('paid', 'shipped')
left join shop.reviews r             on r.product_id = p.id
group by grouping sets ((cat.name, p.name), (cat.name), ())
having sum(oi.qty) is not null
order by category nulls last, revenue desc nulls last;


-- 6. Shipments vs payments timing (interval maths, date_part, filter)
select
    o.id                                                           as order_id,
    o.status,
    o.placed_at,
    pay.paid_at,
    sh.shipped_at,
    sh.carrier,
    pay.paid_at - o.placed_at                                      as time_to_pay,
    sh.shipped_at - pay.paid_at                                    as time_to_ship,
    date_part('day', sh.shipped_at - o.placed_at)                  as days_total,
    a.city || ', ' || a.country                                    as ship_to
from shop.orders o
left join shop.payments  pay on pay.order_id = o.id
left join shop.shipments sh  on sh.order_id  = o.id
left join shop.addresses a   on a.id = sh.address_id
where o.placed_at >= now() - interval '2 years'
  and (sh.shipped_at is null or sh.shipped_at > pay.paid_at)
order by days_total desc nulls last, o.placed_at desc
limit 50;


-- 7. Two short statements on consecutive lines (caret must pick the right one)
select count(*) as customers from shop.customers;
select count(*) as products  from shop.products;


-- 8. One statement spread over many short lines
select
    c.id
  , c.email
  , c.full_name
  , c.created_at
  , (select count(*) from shop.orders o where o.customer_id = c.id)      as orders
  , (select count(*) from shop.reviews r where r.customer_id = c.id)     as reviews
  , (select max(o.placed_at) from shop.orders o where o.customer_id = c.id) as last_order
from
    shop.customers c
where
    c.created_at < now()
order by
    last_order desc nulls last
limit
    30;


-- 9. Abandoned carts: NOT EXISTS + string_agg + numeric formatting
select
    ct.id                                              as cart_id,
    cu.full_name,
    ct.updated_at,
    now() - ct.updated_at                              as idle_for,
    string_agg(p.name || ' x' || ci.qty, ', ' order by p.name) as items,
    to_char(sum(ci.qty * p.price), 'FM999,999,990.00')  as cart_value
from shop.carts ct
join shop.cart_items ci on ci.cart_id = ct.id
join shop.products   p  on p.id = ci.product_id
left join shop.customers cu on cu.id = ct.customer_id
where not exists (
    select 1
    from shop.orders o
    where o.customer_id = ct.customer_id
      and o.placed_at > ct.updated_at + interval '7 days'
)
group by ct.id, cu.full_name, ct.updated_at
order by sum(ci.qty * p.price) desc
limit 20;


-- 10. Explain this one (Cmd+Shift+E) and open Graph / Compare
explain (analyze, buffers, format json)
select
    p.name,
    count(*)            as times_ordered,
    sum(oi.qty)         as units,
    avg(oi.unit_price)  as avg_price
from shop.order_items oi
join shop.products p on p.id = oi.product_id
join shop.orders   o on o.id = oi.order_id
where o.placed_at > now() - interval '1 year'
group by p.name
order by units desc
limit 10;
