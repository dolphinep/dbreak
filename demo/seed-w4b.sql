-- W4b demo data: the special cell editors (enum, boolean, date / timestamp,
-- jsonb, bytea) and Thai text with stacked marks for the grid check.
-- Loaded by demo/up.sh after seed-w2c.sql. Safe to re-run.

drop schema if exists cafe cascade;
create schema cafe;
comment on schema cafe is 'W4b demo: daily specials (special cell editors, Thai text)';

create type cafe.dish_kind as enum ('main', 'drink', 'dessert', 'side');

create table cafe.specials (
    id          serial primary key,
    menu_id     integer references public.menu (id),
    title       text not null,
    kind        cafe.dish_kind not null default 'main',
    active      boolean,
    starts_at   timestamptz not null default now(),
    ends_on     date,
    meta        jsonb,
    label_png   bytea
);
comment on table cafe.specials is 'today''s specials, Thai titles with tone marks';

insert into cafe.specials (menu_id, title, kind, active, starts_at, ends_on, meta) values
    (1, 'ข้าวผัดกะเพราไก่ไข่ดาว', 'main', true,  '2026-12-06 07:30:00+07', '2026-12-13',
        '{"spicy": 3, "tags": ["ไข่ดาว", "กะเพรา"], "price": {"thb": 65, "promo": null}}'),
    (2, 'ก๋วยเตี๋ยวต้มยำน้ำข้น', 'main', true,  '2026-12-06 08:00:00+07', '2026-12-20',
        '{"spicy": 2, "tags": ["น้ำข้น"], "price": {"thb": 70, "promo": 59}}'),
    (3, 'ชาไทยเย็น', 'drink', false, '2026-12-06 09:15:00+07', null,
        '{"sweet": "น้อย", "ice": true}'),
    (4, 'ขนมปังปิ้งสังขยาใบเตย', 'dessert', null, '2026-12-07 07:00:00+07', '2026-12-31',
        '{"tags": ["ใบเตย", "สังขยา"], "kcal": 320}'),
    (5, 'น้ำพริกอ่องผักลวก', 'side', true,  '2026-12-07 11:00:00+07', null,
        '{"spicy": 1}'),
    (6, 'ปั้นสิบนึ่งไส้หมูสับ', 'side', false, '2026-12-08 10:30:00+07', '2026-12-09',
        '{"pieces": 6, "steamed": true}'),
    (7, 'กาแฟดำร้อน (อเมริกาโน่) แก้วใหญ่พิเศษ', 'drink', true, '2026-12-08 06:45:00+07', null,
        '{"shots": 2, "size": "L"}'),
    (8, 'ผัดซีอิ๊วเส้นใหญ่หมูนุ่ม', 'main', null, '2026-12-09 12:00:00+07', '2026-12-16',
        null);

update cafe.specials set label_png = decode('89504e470d0a1a0a0000000d49484452', 'hex') where id = 1;
