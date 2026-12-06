alter table customers drop column phone;
alter table customers rename column display_name to full_name;
comment on column customers.full_name is null;
