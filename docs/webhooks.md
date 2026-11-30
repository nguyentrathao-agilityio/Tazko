# Webhooks

Company owners add webhooks under **Integrations → Webhooks**. Tazko then sends a `POST` with a JSON body to the address each time a chosen event happens.

## Who sees what

- Only company owners can list, add, pause, test or delete webhooks. Members get `403`.
- A webhook sees what the owner who added it can see, and no more. Events come only from projects that owner belongs to (all of them, or the projects chosen when adding it) and from boards that owner can open. Restricted boards the owner is not on never produce a delivery.
- The check runs when an event is queued and again right before each delivery, so when the owner leaves a project or loses access to a board, that project or board stops sending, including deliveries already waiting to be retried.
- If the owner who added it is no longer a company owner (or their account is disabled), the webhook stops sending and its waiting deliveries are marked failed. Another owner can delete it and add a new one.
- A new or resumed webhook starts from now: events from before it was added, or from while it was paused, are not sent.

## Events

| Event | When |
| --- | --- |
| `card.created` | A card is added or copied (one delivery per card when several are added at once) |
| `card.updated` | A card's title, description, dates, labels or other details change, or it is marked not done |
| `card.moved` | A card moves to another list (one delivery per card when a whole list is moved) |
| `card.completed` | A card is marked done, also together with other changes and when a repeating card rolls over |
| `card.archived` | A card is archived (one delivery per card when a whole list is archived) |
| `comment.created` | Someone comments on a card |
| `member.added` | Someone is added to a project, accepts a project invite or is made a project owner |
| `board.created` | A board is made |
| `board.digest` | Once a day at the chosen hour: a summary of each board with something to report (one delivery per board) |
| `ping` | **Send test event** was clicked |

## The message

```http
POST /hooks/tazko HTTP/1.1
Content-Type: application/json
User-Agent: Tazko-Webhooks/1
Tazko-Event: card.moved
Tazko-Delivery: 4127
Tazko-Signature: t=1763600000,v1=5f0c…e2

{
  "event": "card.moved",
  "company": "tazko-demo",
  "created_at": 1763599998,
  "actor": { "id": 3, "name": "Mai Tran", "email": "mai@example.com" },
  "project": { "id": 1, "name": "Website relaunch" },
  "board": { "id": 2, "name": "Sprint 12" },
  "card": {
    "id": 41,
    "title": "Ship the beta",
    "description": "Plain text of the description",
    "due_at": 1763856000,
    "done": false,
    "archived": false,
    "list": { "id": 7, "name": "Doing" },
    "created_at": 1763000000,
    "updated_at": 1763599998
  },
  "from_list": { "id": 6, "name": "To do" }
}
```

Extra fields by event: `board.digest` has `period` (`from`, `to`) and four sections, `due_soon` (open cards due in the next 24 hours), `overdue` (open cards past their due date), `completed` (cards marked done in the last 24 hours) and `created` (cards added in the last 24 hours). Each section is `{ "count": n, "cards": [{ "id", "title", "list", "due_at" }] }` with at most 20 cards; `count` stops at 200. Boards with nothing in any section are skipped, and so are closed boards and archived projects. The hour is chosen when the webhook is added (stored as a UTC hour, `digest_hour`, default 01:00 UTC); a webhook added after today's hour sends its first summary tomorrow. Each summary covers the time since the previous one (at most one day). The hour can be changed on the webhook's row (or `PATCH /api/v1/c/{company}/webhooks/{hook}` with `digest_hour`); changing it, or resuming a paused webhook, waits for the next time that hour comes round. The page converts your local hour to a whole UTC hour, so in a time zone with a half-hour offset the summary arrives half an hour early, and it moves by an hour when daylight saving starts or ends. `card.updated` has `changed` (the names of the fields that changed), `card.moved` has `from_list`, `comment.created` has `comment` (`id`, `body`, `created_at`), `member.added` has `member` and `role`. Times are Unix seconds.

Tazko waits 10 seconds for an answer and does not follow redirects. Any `2xx` answer counts as delivered.

## Slack channels

A webhook can post to a Slack channel instead of sending JSON: choose **Send as → Slack channel messages** and paste a Slack incoming webhook address (`https://hooks.slack.com/services/…`; in Slack: create an app, turn on *Incoming Webhooks* and add one for the channel). Any other address is refused for this format.

- The same events, project choice, retries, deliveries log and pause apply. Each event becomes one short message, for example "*Mai* moved *Ship the beta* from To do to Doing on Sprint 12", with a link to the card; comments are quoted (up to 300 characters).
- `board.digest` becomes a daily summary per board: overdue, due in the next 24 hours, completed and new cards, five of each with a link and "…and N more".
- Text from cards and names is escaped: `<`, `>` and `&` are encoded (so no `<!channel>`, mentions or hidden links), and formatting characters, `@`, `:` and `.` get an invisible space so they cannot bold text, mention people or turn names into links. People without a name are shown by the part of their email before `@`, never the full address. Link previews and name linking are off.
- Messages to one channel go out one at a time, oldest first (one every few seconds), so they arrive in order and stay under the channel's rate limit.
- The Slack address works like a password: the webhook list shows only its start (`https://hooks.slack.com/services/T…/…`). No signing secret is shown or sent for this format.
- **Send test event** posts "Test message from Tazko" to the channel.
- Not included yet: link previews of Tazko addresses posted in Slack, a `/tazko` command and buttons in messages.

## Checking the signature

When a webhook is added, Tazko shows its signing secret (`whsec_…`) once. Keep it in your receiver's settings. If it is lost or leaked, open Integrations → Webhooks → Deliveries and press **New secret** (or `POST /api/v1/c/{company}/webhooks/{hook}/secret`): Tazko shows a new secret once, deliveries sent from then on are signed with it, and the old one stops matching, so update the receiver right away. Only the owner who added the webhook can do this, while they are still a company owner (or with their manage token that is not limited to projects); the change is written to the audit log.

`Tazko-Signature` is `t=<unix seconds>,v1=<hex>`, where `<hex>` is HMAC-SHA256 with the secret as the key over `<t>.<raw body>`. To check a message:

1. Split the header into `t` and `v1`.
2. Compute HMAC-SHA256(secret, `t + "." + raw request body`) as lowercase hex. Use the raw bytes you received, before parsing the JSON.
3. Compare it with `v1` using a constant-time comparison.
4. Refuse messages whose `t` is more than 5 minutes away from your clock, so an old message cannot be replayed.
5. `Tazko-Delivery` stays the same when a delivery is retried, so it can be used to ignore duplicates. **Redeliver** creates a new delivery number.

Node.js:

```js
import crypto from 'node:crypto'

export function verify(secret, header, rawBody) {
  const { t, v1 } = Object.fromEntries(header.split(',').map((p) => p.split('=')))
  if (Math.abs(Date.now() / 1000 - Number(t)) > 300) return false
  const expected = crypto.createHmac('sha256', secret).update(`${t}.${rawBody}`).digest('hex')
  return v1.length === expected.length && crypto.timingSafeEqual(Buffer.from(v1), Buffer.from(expected))
}
```

Python:

```python
import hashlib, hmac, time

def verify(secret: str, header: str, raw_body: bytes) -> bool:
    parts = dict(p.split("=", 1) for p in header.split(","))
    if abs(time.time() - int(parts["t"])) > 300:
        return False
    signed = parts["t"].encode() + b"." + raw_body
    expected = hmac.new(secret.encode(), signed, hashlib.sha256).hexdigest()
    return hmac.compare_digest(expected, parts["v1"])
```

## Retries and the log

A delivery that gets no `2xx` answer is tried again after 1 minute, 5 minutes, 30 minutes, 2 hours, 6 hours and 12 hours (seven tries over about a day), then marked failed. **Deliveries** shows the latest 50 with the answer code, time taken and when the next try is. **Redeliver** sends a failed delivery again. A paused webhook keeps its queued deliveries until it is resumed; test events and redeliveries are refused while it is paused. Finished deliveries are removed after 30 days.

## Addresses

Addresses must start with `https://` and must reach the public internet. Tazko refuses addresses that resolve to private, loopback, link-local or other internal ranges (for example `10.x`, `192.168.x`, `127.0.0.1`, `169.254.169.254`, `::1`, `fd00::/8`, IPv4-compatible `::/96`, Teredo `2001::/32`), addresses with a user name or password, and other schemes. The address is checked when it is saved and again at every delivery, and the connection only goes to the addresses that passed the check, so a name that later points somewhere internal is refused. Webhook connections never use a proxy from the server's environment (`HTTPS_PROXY` and similar), because a proxy would connect on its own and skip this check.

For local development only, `TAZKO_WEBHOOKS_ALLOW_LOCAL=1` lets webhooks use `http://` and loopback addresses (`127.0.0.1`, `::1`, `localhost`). Private network ranges stay refused. Do not set it on a public server.

## How the secret is kept

Tazko stores a random salt per webhook, not the secret. The secret is derived from the server secret (`TAZKO_SECRET`, or the `secret` file in the data folder) and that salt each time a message is signed, so a copy of a company database alone does not reveal it. Changing the server secret changes every webhook's signing secret; receivers then need the webhooks added again.
