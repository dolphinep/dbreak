alter table customers rename column full_name to display_name;
alter table customers add column phone varchar(20);
comment on column customers.display_name is 'shown on receipts';
