//! Canned replies for demo and screenshot runs: no network, no key.

use std::sync::atomic::AtomicBool;

use super::{AiEvent, AiProvider, ChatFuture, ChatRequest, Usage};

pub struct FakeProvider;

const QUERY_REPLY: &str = concat!(
    "Join `orders` to `menu` on `menu_id`, keep the last 7 days and rank by quantity:\n\n",
    "```sql\n",
    "select m.name,\n",
    "       sum(o.qty)           as sold,\n",
    "       sum(o.qty * m.price) as revenue\n",
    "from orders o\n",
    "join menu m on m.id = o.menu_id\n",
    "where o.ordered_at >= now() - interval '7 days'\n",
    "group by m.name\n",
    "order by sold desc\n",
    "limit 5;\n",
    "```\n\n",
    "Read-only, so it is safe on prod. Add `m.id` to the `group by` if two items can share a name."
);

const ERROR_REPLY: &str = "PostgreSQL cannot find a column called `nme` in `menu` — it is a typo for `name` \
(the hint points at `menu.name`). The table has `id, name, price, calories, tags, created_at, photo`.\n\n\
```sql\n\
select name, price\n\
from menu\n\
where calories > 300\n\
order by price desc;\n\
```";

const PLAN_REPLY: &str = "The planner reads all of `orders` with a sequential scan, then hashes `menu` \
to join. With a few thousand rows that is fine; on a large table filter first and index the join key:\n\n\
```sql\n\
create index if not exists orders_menu_id_idx on orders (menu_id);\n\
```";

const RESULT_REPLY: &str = "**main** leads with 3 of the 8 specials, and 2 of them are active. \
**dessert** has a single dish and it is not active (`active` is NULL), so the dessert slot is empty today. \
Nothing looks broken: the counts add up to 8 and no row has a NULL `kind`.\n\n\
A grouped bar chart shows listed against active dishes per kind:\n\n\
```json\n\
{\"chart\":\"bar\",\"x\":\"kind\",\"y\":[\"dishes\",\"active\"],\"agg\":\"none\"}\n\
```\n\n\
To see which dishes are off:\n\n\
```sql\n\
select title, kind from cafe.specials where active is not true order by kind;\n\
```";

const GENERATOR_REPLY: &str = "Most picks look right. Two changes: `products.sku` reads better as a \
short code than lorem words, and `payments.method` should come from a fixed list:\n\n\
```json\n\
{\"generators\": {\"products.sku\": \"uuid\", \"payments.method\": \"enum pick\", \"customers.full_name\": \"full name\"}}\n\
```\n\n\
Nothing here runs by itself: apply the choices, check the preview, then Apply or open the script in a console.";

fn reply_for(req: &ChatRequest) -> &'static str {
    let last = req
        .turns
        .last()
        .map(|t| t.text.to_ascii_lowercase())
        .unwrap_or_default();
    if last.contains("analyse this result") {
        RESULT_REPLY
    } else if last.contains("test-data generator") {
        GENERATOR_REPLY
    } else if last.contains("error") {
        ERROR_REPLY
    } else if last.contains("plan") {
        PLAN_REPLY
    } else {
        QUERY_REPLY
    }
}

impl AiProvider for FakeProvider {
    fn label(&self) -> String {
        "demo".into()
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        _cancel: &'a AtomicBool,
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let text = reply_for(req);
            for piece in text.split_inclusive(' ') {
                on(AiEvent::Delta(piece.to_owned()));
                // A little pacing so the stream is visible (own thread).
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            Ok(Usage {
                input_tokens: (req.system.len() as u64).div_ceil(4),
                output_tokens: (text.len() as u64).div_ceil(4),
            })
        })
    }
}
