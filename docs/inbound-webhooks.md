# Incoming webhooks

A project owner can give a board one or more secret addresses (Board menu → Incoming webhooks). Another tool sends JSON to the address and Tazko creates or updates a card.

## Sending

```
POST https://<tazko>/api/v1/in/<company>/<secret>
Content-Type: application/json

{ "id": "E-17", "title": "Checkout fails", "description": "**Steps**: open the cart", "labels": ["Bug"], "due": "2030-01-02" }
```

- Answer `201` with `{ "card": 142, "created": true }` for a new card, `200` when a card with the same `id` from this webhook already exists and was updated.
- `400` the body is not JSON, `202` the preset ignored this kind of message (for example a resolved issue; noted in the delivery log), `413` larger than 1 MB (refused before it is read, so it is not in the delivery log; neither are requests refused with `429`, so a flood cannot push real deliveries out of the log), `422` no title at the mapped place, `409` the board is closed, `429` more than 60 requests a minute to one webhook, or 600 a minute from one client address to the webhooks of one company (with `Retry-After`), `404` unknown, replaced or turned-off address.
- No cookie or CSRF token is used: the secret in the address is the only credential. Treat the address like a password.

## Field mapping

Each field is a JSON pointer into the body. Defaults: title `/title`, description `/description` (Markdown, sanitised), labels `/labels` (an array of names, an array of objects with a `name`, or a comma-separated string; names not on the board are noted in the delivery log; labels are only added, never removed), due `/due` (unix seconds, `YYYY-MM-DD` at noon UTC, or an ISO date and time such as `2030-01-02T10:00:00Z` or `+07:00`), id `/id` (up to 200 characters). An empty pointer ignores that field.

## Presets

Instead of a mapping, a webhook can read a tool's own payload. Choose it under **Sent by** when adding the webhook, then paste the address into that tool's webhook settings.

| Preset | Accepts | Card |
| --- | --- | --- |
| Read AI meeting reports (`read_ai`) | The meeting report webhook (`session_id`, `title`, `summary`, `action_items`, `report_url`) | Title `Meeting: <title>`; description with the summary, the action items as a list and a link to the report; one card per meeting (`session_id`) |
| Sentry issue alerts (`sentry`) | Issue alert (`event_alert`: `data.event`, `data.issue_alert`) and issue (`data.issue`) webhooks from an internal integration | Title of the event or issue; description with the alert rule, level, culprit and a link to the issue; the level (for example `error`) as a label if the board has one with that name; one card per issue (`issue_id`) |

- **Read AI:** in Read AI, add a webhook (Integrations → Webhooks) with the Tazko address. Each finished meeting report creates a card; sending the same report again updates it.
- **Sentry:** create an internal integration with the Tazko address as its webhook URL and the issue or alert resources ticked, then add "Send a notification via" that integration to an alert rule. Repeated alerts for one issue update the same card.
- Only `http` and `https` links are kept, and text from the tool is escaped so it cannot add its own links or formatting. A payload that is not the tool's shape is refused with `422` and shown under Deliveries. For Sentry, only new issues (`created`) and fired alerts (`triggered`) make cards; other actions (resolved, assigned and so on) answer `202` and are noted. The link points at the issue, not the single event, so repeated alerts do not rewrite the description. Titles longer than 500 characters are shortened.
- The tools' own request signatures are not checked yet; as for any incoming webhook, the secret address is the credential.

## Safety

- Only the hash of the secret is stored; the address is shown once when created or replaced.
- A webhook works only while the project owner who added it is still an owner of the project, while the project is neither archived nor deleted, and, on a restricted board, while that owner still has access to the board.
- Webhooks can be managed only from a signed-in session, not with an API token, so a revoked token leaves no webhook behind.
- A mapped card in an archived list is not updated; a new card is added instead.
- Cards are changed in the name of that owner: the activity log shows their name.
- Changes show in the card activity like edits made by hand, but they are not added to anyone's undo history. A delivery that changes nothing leaves the card as it is.
- If the audit entry cannot be written, the webhook still works and the address is still shown; the failure is written to the server log.
- Every request for a known address is logged (status, card, id, note); the last 200 per webhook are kept and shown under Deliveries. Adding, replacing and turning off a webhook is written to the company audit log.
